//! What an account has used of its plan, as Codex itself says it: `codex app-server` is asked over
//! its stdio, one line of JSON each way. It reads its own login and asks its own server; the app
//! sees no token. The command is marked experimental, so whatever goes wrong is "no reading",
//! never an error to show.
//!
//! A turn that is over tells the same in its conversation's rows ([`told`]), with no program to run.
//! Only that turn's: one that came here from a full account carries that account's numbers.

use chrono::{DateTime, SecondsFormat};
use serde_json::{Value, json};

use crate::account_card::as_words;
use crate::accounts::{Limit, Usage};
use crate::{clamp_field, clamp_pct};

/// What Codex is started with. No turn runs in it, so what a sandbox would allow is all the same;
/// but on Windows a Codex with one may set it up at a start, and then an administrator's prompt
/// comes up out of nowhere. Without quotes: Codex takes the bare word too, and from npm it is a
/// script that would pass them on in its own way.
pub const ARGS: [&str; 3] = ["-c", "sandbox_mode=danger-full-access", "app-server"];

/// The ids of what it is asked.
const HELLO: u64 = 1;
const LIMITS: u64 = 2;
/// The longest name of a plan.
const PLAN_MOST: usize = 32;

/// The first line to it.
pub fn hello(version: &str) -> String {
    let client = json!({"name": "trunkr", "title": "Trunkr", "version": version});
    let params = json!({"clientInfo": client});
    json!({"jsonrpc": "2.0", "id": HELLO, "method": "initialize", "params": params}).to_string()
}

/// What a line of Codex's says.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// It is ready: these lines ask it.
    Ready([String; 2]),
    Used(Used),
    /// It will not say.
    Refused,
    /// Something else: the answer is still to come.
    Other,
}

/// What an account has used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Used {
    /// The plan's name: "Plus".
    pub plan: Option<String>,
    pub usage: Option<Usage>,
}

/// Reads `line`, which came at `now` (ms).
pub fn answer(line: &str, now: f64) -> Answer {
    let Ok(said) = serde_json::from_str::<Value>(line) else { return Answer::Other };
    // Codex's own questions have ids too, and a method.
    match said["id"].as_u64().filter(|_| said["method"].is_null()) {
        Some(HELLO | LIMITS) if !said["error"].is_null() => Answer::Refused,
        Some(HELLO) => Answer::Ready([
            json!({"jsonrpc": "2.0", "method": "initialized"}).to_string(),
            json!({"jsonrpc": "2.0", "id": LIMITS, "method": "account/rateLimits/read"})
                .to_string(),
        ]),
        Some(LIMITS) => Answer::Used(used(&said["result"]["rateLimits"], ASKED, now)),
        _ => Answer::Other,
    }
}

/// What the `rate_limits` of a turn's row say, which was written at `at` (ms); `None`: nothing of
/// the plan, as those of one model's own limit.
pub(super) fn told(limits: &Value, at: f64) -> Option<Used> {
    let plans = |id: &Value| id.is_null() || id == "codex";
    Some(used(limits, IN_A_ROW, at))
        .filter(|used| used.usage.is_some() && plans(&limits["limit_id"]))
}

/// What the same is called in an answer and in a conversation's row: how much of a window is used,
/// how long it is, when it resets, and the plan.
const ASKED: [&str; 4] = ["usedPercent", "windowDurationMins", "resetsAt", "planType"];
const IN_A_ROW: [&str; 4] = ["used_percent", "window_minutes", "resets_at", "plan_type"];

fn used(limits: &Value, [percent, minutes, resets, plan]: [&str; 4], now: f64) -> Used {
    let window = |key: &str| {
        let window = &limits[key];
        let resets = window[resets].as_i64().and_then(|secs| DateTime::from_timestamp(secs, 0));
        Some(Limit {
            key: window_key(window[minutes].as_f64()?),
            pct: clamp_pct(&window[percent])?,
            resets_at: resets.map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        })
    };
    let windows: Vec<Limit> =
        [window("primary"), window("secondary")].into_iter().flatten().collect();
    let plan = clamp_field(&limits[plan], PLAN_MOST);
    Used {
        plan: (!plan.is_empty() && plan != "unknown").then(|| as_words(&plan)),
        usage: (!windows.is_empty()).then(|| Usage { at: now, limits: windows, resets: vec![] }),
    }
}

/// The name of a window of `minutes`: the one Claude Code's limits have for the same.
pub(super) fn window_key(minutes: f64) -> String {
    match minutes as u64 {
        300 => "five_hour".into(),
        10_080 => "seven_day".into(),
        m if m % 1440 == 0 => format!("{}_day", m / 1440),
        m if m % 60 == 0 => format!("{}_hour", m / 60),
        m => format!("{m}_minute"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_card::limit_label;

    const NOW: f64 = 1_798_200_000_000.0;

    /// As Codex 0.166 answers.
    #[test]
    fn codex_says_what_its_account_has_used() {
        let said = |line: Value| answer(&line.to_string(), NOW);
        let ready = said(json!({"id": 1, "result": {"userAgent": "x"}}));
        let Answer::Ready([first, second]) = ready else { panic!("{ready:?}") };
        assert!(first.contains(r#""method":"initialized""#) && !first.contains(r#""id""#));
        assert!(second.contains(r#""method":"account/rateLimits/read""#));

        let notice = json!({"method": "remoteControl/status/changed", "params": {}});
        assert_eq!(said(notice), Answer::Other);
        assert_eq!(said(json!({"id": 2, "method": "item/tool/call"})), Answer::Other, "its own");
        assert_eq!(answer("WARN x", NOW), Answer::Other);
        let error = json!({"code": -32600, "message": "authentication required"});
        assert_eq!(said(json!({"error": error, "id": 2})), Answer::Refused);

        let limits = json!({
            "primary": {"usedPercent": 41, "windowDurationMins": 300, "resetsAt": 1_798_209_969},
            "secondary": {"usedPercent": 100.4, "windowDurationMins": 10_080, "resetsAt": null},
            "credits": null, "planType": "plus"
        });
        let Answer::Used(used) = said(json!({"id": 2, "result": {"rateLimits": limits}})) else {
            panic!("an answer")
        };
        assert_eq!(used.plan.as_deref(), Some("Plus"));
        let usage = used.usage.unwrap();
        let limits = usage.limits.iter().map(|l| (&*l.key, l.pct, l.resets_at.as_deref()));
        let first = ("five_hour", 41, Some("2026-12-25T14:46:09Z"));
        assert_eq!(limits.collect::<Vec<_>>(), [first, ("seven_day", 100, None)]);
        assert_eq!(usage.at, NOW);

        let empty = said(json!({"id": 2, "result": {"rateLimits": {"planType": "unknown"}}}));
        assert_eq!(empty, Answer::Used(Used::default()));
    }

    #[test]
    fn a_window_has_a_name() {
        let label = |minutes: f64| limit_label(&window_key(minutes));
        assert_eq!([label(300.0), label(10_080.0)], ["5-hour", "Weekly"]);
        assert_eq!([label(43_200.0), label(120.0), label(45.0)], ["30 day", "2 hour", "45 minute"]);
    }
}
