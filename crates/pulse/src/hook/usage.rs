//! How much of its plan an account has used (week and 5 hours), for the pane's header and the account
//! cards. The hook never asks for it itself, as it must not hold up Claude Code: it reads the last
//! answer from a small file, and where that is old, at a turn's start or end, a worker of its own
//! asks for the next one. Per account all by itself: the file is in the account's folder.

use std::fs;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_config::format::{parse, to_compact};
use trunkr_core::clock::epoch_ms;

use super::{Hook, Pane, State};
use crate::accounts::{
    GRANT_MAX, LIMIT_MAX, RESET_MAX, USAGE_CACHE, Usage, is_limit_key, last_usage, read_json,
};
use crate::clamp_pct;

/// Where the worker asks. `cedar_ember=1` adds the limit resets the account holds, as Claude Code
/// reads them. Not its `skip_spend=1`: that would leave out the `extra_usage` the cards show.
pub const URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1";
/// What it sends besides the login.
pub const HEADERS: [(&str, &str); 4] = [
    ("anthropic-beta", "oauth-2025-04-20"),
    ("anthropic-version", "2023-06-01"),
    ("accept", "application/json"),
    ("user-agent", trunkr_core::names::PULSE_DIR),
];

/// It asks at most this often (ms).
const TTL: f64 = 60.0 * 1000.0;
/// An older answer is not shown any more (ms).
const SHOWN: f64 = 15.0 * 60.0 * 1000.0;
/// So long another worker may be under way (ms).
const UNDER_WAY: u64 = 20 * 1000;
/// When the last worker started.
const LOCK: &str = "usage-refresh.lock";

impl Hook {
    /// The last answer, whichever app's hook took it, onto the line.
    pub(super) fn add_usage(&self, pane: &Pane, state: &mut State, now: u64) {
        if !pane.usage {
            return;
        }
        let fresh = |usage: &Usage| now as f64 - usage.at <= SHOWN;
        let Some(usage) = last_usage(&self.base).filter(fresh) else { return };
        for (name, key) in [("wk", "seven_day"), ("s5", "five_hour")] {
            if let Some(limit) = usage.limits.iter().find(|limit| limit.key == key) {
                state.insert(name.into(), json!(limit.pct));
            }
        }
    }

    /// Whether a worker is to ask now. That one is said to be under way from here on, so that no other
    /// event starts a second.
    pub(super) fn usage_is_due(&self, now: u64) -> bool {
        if last_usage(&self.base).is_some_and(|usage| now as f64 - usage.at < TTL) {
            return false;
        }
        let lock = self.dir().join(LOCK);
        let started = fs::metadata(&lock).and_then(|meta| meta.modified()).map(epoch_ms);
        if started.is_ok_and(|at| now.saturating_sub(at) < UNDER_WAY) || self.token(now).is_none() {
            return false;
        }
        fs::create_dir_all(self.dir()).and_then(|()| fs::write(lock, now.to_string())).is_ok()
    }

    /// The account's login, or none: billed by a key there is no plan, and one that has expired would
    /// only be refused.
    fn token(&self, now: u64) -> Option<String> {
        if self.api_key {
            return None;
        }
        let login = &read_json(&self.base.join(".credentials.json"))?["claudeAiOauth"];
        if login["expiresAt"].as_f64().is_some_and(|at| at <= now as f64) {
            return None;
        }
        login["accessToken"].as_str().filter(|token| !token.is_empty()).map(str::to_owned)
    }

    /// The worker's whole task: `ask`s for the usage with the account's login, which is read here and
    /// is nowhere but in memory, and keeps the answer for the next lines. One without a limit in it is
    /// none, and the last one stays.
    pub fn refresh_usage(&self, now: impl Fn() -> u64, ask: impl FnOnce(&str) -> Option<String>) {
        let answer = self.token(now()).and_then(|token| ask(&token));
        let Some(cache) = answer.and_then(|body| to_keep(&parse(&body).ok()?, now())) else {
            return;
        };
        let _ = fs::create_dir_all(self.dir())
            .and_then(|()| write_atomic(&self.dir().join(USAGE_CACHE), cache.as_bytes()));
    }
}

/// The file's text for the answer `body`, or `None` when no limit is in it: kept, it would drop the
/// last answer and hold off the next try.
fn to_keep(body: &Value, now: u64) -> Option<String> {
    let limits = limits(body);
    let pct = |key: &str| clamp_pct(&body[key]["utilization"]);
    let resets = resets(&body["cedar_ember"], now);
    (!limits.is_empty()).then(|| {
        let (wk, s5) = (pct("seven_day"), pct("five_hour"));
        to_compact(&json!({"wk": wk, "s5": s5, "at": now, "lim": limits, "rs": resets}))
    })
}

/// Every limit the answer has, with the time it resets, in its order: they are added and renamed, so
/// it is whatever has a number in `utilization`. What a broken answer can put on disk is bounded: a
/// name or a time that does not fit is left out, never mended.
fn limits(body: &Value) -> Vec<Value> {
    let limit = |(key, limit): (&String, &Value)| {
        let pct = clamp_pct(&limit["utilization"]).filter(|_| is_limit_key(key))?;
        let resets =
            limit["resets_at"].as_str().filter(|at| at.encode_utf16().count() <= RESET_MAX);
        Some(json!({"k": key, "u": pct, "r": resets}))
    };
    body.as_object().into_iter().flatten().filter_map(limit).take(LIMIT_MAX).collect()
}

/// The limit resets the account can still use: per grant how many are left and when they end, counted
/// as Claude Code counts them (eligible, some left, not paused, not over; an end that does not read is
/// none). Using one is the user's click on claude.ai, never ours.
fn resets(block: &Value, now: u64) -> Vec<Value> {
    let grant = |grant: &Value| {
        let left = grant["resets_left"].as_f64().filter(|n| n.fract() == 0.0);
        let left = left.filter(|n| (1.0..=1000.0).contains(n) && grant["paused"] != true)?;
        let end = grant["ends_at"].as_str().filter(|at| at.encode_utf16().count() <= RESET_MAX);
        let end = end.and_then(|at| DateTime::parse_from_rfc3339(at).ok());
        if end.is_some_and(|end| end.timestamp_millis() <= now as i64) {
            return None;
        }
        let end =
            end.map(|end| end.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true));
        Some(json!({"n": left as u32, "e": end}))
    };
    let grants = block["grants"].as_array().filter(|_| block["eligible"] == true);
    grants.into_iter().flatten().filter_map(grant).take(GRANT_MAX).collect()
}
