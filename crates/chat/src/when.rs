//! When something was said, as the reader's clock has it: the time alone for today, with its day
//! before that.

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};

fn local(at: u64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(i64::try_from(at).ok()?).single()
}

/// `14:32`, `Yesterday 14:32`, `Mon 14:32`, `3 Dec 14:32`, `3 Dec 2025 14:32`; `now` and `at` in
/// Unix ms. `None`: no time there is.
pub fn short(at: u64, now: u64) -> Option<String> {
    let (at, now) = (local(at)?, local(now)?);
    let time = at.format("%H:%M");
    Some(match day(at.date_naive(), now.date_naive()) {
        Some(day) => format!("{day} {time}"),
        None => time.to_string(),
    })
}

/// `14:32`.
pub fn clock(at: u64) -> Option<String> {
    Some(local(at)?.format("%H:%M").to_string())
}

/// `Tuesday, 29 December 2026, 14:44 to 14:50`; one time where both are the same minute.
pub fn span(from: u64, to: u64) -> Option<String> {
    let (from, to) = (local(from)?, local(to)?);
    let day = |at: DateTime<Local>| {
        format!("{}, {} {}, {}", at.format("%A"), at.day(), at.format("%B %Y"), at.format("%H:%M"))
    };
    let same = from.date_naive() == to.date_naive();
    Some(match (same, from.format("%H:%M").to_string(), to.format("%H:%M").to_string()) {
        (true, a, b) if a == b => day(from),
        (true, _, b) => format!("{} to {b}", day(from)),
        _ => format!("{} to {}", day(from), day(to)),
    })
}

/// The day for a line between two days: `Today`, `Yesterday`, `Mon 21 December`, with the year if
/// it is another.
pub fn day_line(at: u64, now: u64) -> Option<String> {
    let (at, now) = (local(at)?.date_naive(), local(now)?.date_naive());
    Some(match (now - at).num_days() {
        ..=0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let day = format!("{} {} {}", at.format("%a"), at.day(), at.format("%B"));
            if at.year() == now.year() { day } else { format!("{day} {}", at.year()) }
        }
    })
}

/// The same in a narrow place: `Tue 22`.
pub fn day_short(at: u64, now: u64) -> Option<String> {
    let (day, today) = (local(at)?.date_naive(), local(now)?.date_naive());
    Some(match (today - day).num_days() {
        ..=0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => format!("{} {}", day.format("%a"), day.day()),
    })
}

/// A time still to come: `17:00`, `Fri 09:00`, `9 Jan 09:00`.
pub fn ahead(at: u64, now: u64) -> Option<String> {
    let (at, now) = (local(at)?, local(now)?);
    let time = at.format("%H:%M");
    Some(match (at.date_naive() - now.date_naive()).num_days() {
        ..=0 => time.to_string(),
        1..=6 => format!("{} {time}", at.format("%a")),
        _ => format!("{} {} {time}", at.day(), at.format("%b")),
    })
}

/// Whether both are on the same day.
pub fn same_day(a: u64, b: u64) -> bool {
    match (local(a), local(b)) {
        (Some(a), Some(b)) => a.date_naive() == b.date_naive(),
        _ => true,
    }
}

/// `None`: today (or a clock that was ahead).
fn day(at: NaiveDate, today: NaiveDate) -> Option<String> {
    Some(match (today - at).num_days() {
        ..=0 => return None,
        1 => "Yesterday".to_owned(),
        2..=6 => at.format("%a").to_string(),
        _ if at.year() == today.year() => format!("{} {}", at.day(), at.format("%b")),
        _ => format!("{} {}", at.day(), at.format("%b %Y")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(y: i32, m: u32, d: u32, h: u32, min: u32) -> u64 {
        Local.with_ymd_and_hms(y, m, d, h, min, 5).unwrap().timestamp_millis() as u64
    }

    #[test]
    fn a_time_says_its_day_only_where_it_is_another() {
        let now = ms(2026, 12, 29, 9, 0);
        let said = |at| short(at, now).unwrap();
        assert_eq!(said(ms(2026, 12, 29, 0, 1)), "00:01");
        assert_eq!(said(ms(2026, 12, 28, 23, 59)), "Yesterday 23:59");
        assert_eq!(said(ms(2026, 12, 23, 14, 32)), "Wed 14:32");
        assert_eq!(said(ms(2026, 12, 3, 14, 32)), "3 Dec 14:32");
        assert_eq!(said(ms(2025, 12, 3, 14, 32)), "3 Dec 2025 14:32");
        // A clock that was ahead says no day that is still to come.
        assert_eq!(said(ms(2026, 12, 30, 8, 0)), "08:00");
        let from = ms(2026, 12, 3, 14, 32);
        assert_eq!(span(from, from).unwrap(), "Thursday, 3 December 2026, 14:32");
        let to = ms(2026, 12, 3, 14, 40);
        assert_eq!(span(from, to).unwrap(), "Thursday, 3 December 2026, 14:32 to 14:40");
        assert_eq!(clock(from).unwrap(), "14:32");
        assert_eq!(ahead(ms(2026, 12, 29, 17, 0), now).unwrap(), "17:00");
        assert_eq!(ahead(ms(2027, 1, 1, 9, 0), now).unwrap(), "Fri 09:00");
        assert_eq!(day_line(from, now).unwrap(), "Thu 3 December");
        assert_eq!(day_line(ms(2025, 12, 3, 1, 1), now).unwrap(), "Wed 3 December 2025");
        assert_eq!(day_short(from, now).unwrap(), "Thu 3");
        assert_eq!(day_line(now, now).unwrap(), "Today");
        assert!(same_day(now, ms(2026, 12, 29, 23, 0)) && !same_day(now, ms(2026, 12, 28, 9, 0)));
        assert_eq!(short(u64::MAX, now), None);
    }
}
