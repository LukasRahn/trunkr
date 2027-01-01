//! What the last sync did, per area: the facts a sync collects (counts, and why an area is not
//! clean), the rows the settings page shows (a level, a one-line summary, the reasons behind the
//! ⓘ), and the plain-text dump it copies.
//!
//! Codes, counts and the names Settings shows anyway, never an error's text or a path: a parse
//! error can quote the decrypted payload, and the dump goes into bug reports. A favorite is keyed
//! by its path, so even its conflict is shown by its label.

use crate::manager::{MemoryProblem, MemoryState};
use crate::payload::{Conflict, Side, js_string, list, truthy};
use serde_json::{Map, Value};
use trunkr_core::picker::label_from_cwd;
use trunkr_pulse::memory::sync::Wait;

/// Where the sync stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    Locked,
    Synced,
    Conflict,
    Offline,
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Off => "off",
            Status::Locked => "locked",
            Status::Synced => "synced",
            Status::Conflict => "conflict",
            Status::Offline => "offline",
            Status::Error => "error",
        }
    }
}

/// What a sync carries, in the order the report lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Settings,
    Workspaces,
    ClaudeAccounts,
    ClaudeSessions,
    SshProfiles,
    SshGroups,
    Favorites,
    /// Theme files (#943): off on a device until it is switched on there.
    Themes,
}

impl Area {
    pub const ALL: [Area; 8] = [
        Area::Settings,
        Area::Workspaces,
        Area::ClaudeAccounts,
        Area::ClaudeSessions,
        Area::SshProfiles,
        Area::SshGroups,
        Area::Favorites,
        Area::Themes,
    ];

    /// Every payload field of the area: its [`Area::key`], and for the workspaces their Abouts
    /// too (#1091), which go up and come in with them.
    pub fn fields(self) -> Vec<&'static str> {
        let mut fields = vec![self.key()];
        if self == Area::Workspaces {
            fields.push(trunkr_core::workspace_about::KEY);
        }
        fields
    }

    pub fn label(self) -> &'static str {
        match self {
            Area::Settings => "Settings",
            Area::Workspaces => "Projects",
            Area::ClaudeAccounts => "Claude accounts",
            Area::ClaudeSessions => "Claude logins",
            Area::SshProfiles => "Servers",
            Area::SshGroups => "Server groups",
            Area::Favorites => "Favorites",
            Area::Themes => "Theme files",
        }
    }

    /// Its field in the payload, and its id in `ui.syncOff` (`ui.syncOn` for [`OFF_BY_DEFAULT`]).
    pub fn key(self) -> &'static str {
        match self {
            Area::Settings => "settings",
            Area::Workspaces => "workspaces",
            Area::ClaudeAccounts => "claudeAccounts",
            Area::ClaudeSessions => "claudeSessions",
            Area::SshProfiles => "sshProfiles",
            Area::SshGroups => "sshGroups",
            Area::Favorites => "favorites",
            Area::Themes => crate::themes::FIELD,
        }
    }

    /// For "12 projects".
    fn noun(self) -> (&'static str, &'static str) {
        match self {
            Area::Settings => ("setting", "settings"),
            Area::Workspaces => ("project", "projects"),
            Area::ClaudeAccounts => ("account", "accounts"),
            Area::ClaudeSessions => ("login", "logins"),
            Area::SshProfiles => ("profile", "profiles"),
            Area::SshGroups => ("group", "groups"),
            Area::Favorites => ("favorite", "favorites"),
            Area::Themes => ("theme file", "theme files"),
        }
    }
}

/// The areas this device does not sync, kept in the config's `ui` (never synced, so the choice is
/// this device's): a list of [`Area::key`]s under this key.
pub const OFF_KEY: &str = "syncOff";

/// The areas switched on for this device that are off until then, under this key of `ui`.
pub const ON_KEY: &str = "syncOn";
/// The areas a device does not sync until it is switched on there (#943: theme files).
pub const OFF_BY_DEFAULT: [Area; 1] = [Area::Themes];

/// Whether `ui.<key>` of `config` lists `area`.
fn listed(config: &Map<String, Value>, key: &str, area: Area) -> bool {
    let ids = config.get("ui").and_then(|u| u.get(key)).and_then(Value::as_array);
    ids.is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(area.key())))
}

/// The areas `config` keeps off, in [`Area::ALL`] order: those in `ui.syncOff`, and each of
/// [`OFF_BY_DEFAULT`] not in `ui.syncOn`; an id nobody knows is ignored.
pub fn off_areas(config: &Map<String, Value>) -> Vec<Area> {
    let by_default = |a: Area| OFF_BY_DEFAULT.contains(&a);
    let off = |&a: &Area| {
        if by_default(a) { !listed(config, ON_KEY, a) } else { listed(config, OFF_KEY, a) }
    };
    Area::ALL.into_iter().filter(off).collect()
}

/// The areas to list on this device. Favorites only while `config` has one of an earlier version, or
/// keeps them off: nothing makes one any more.
pub fn shown_areas(config: &Map<String, Value>) -> Vec<Area> {
    let some = config.get("favorites").and_then(Value::as_array).is_some_and(|f| !f.is_empty());
    let favorites = some || listed(config, OFF_KEY, Area::Favorites);
    Area::ALL.into_iter().filter(|&area| area != Area::Favorites || favorites).collect()
}

/// `config` with `area` switched off (or back on) for this device.
pub fn set_off(config: &Map<String, Value>, area: Area, off: bool) -> Map<String, Value> {
    let was = off_areas(config);
    let off_now = |a: Area| if a == area { off } else { was.contains(&a) };
    let keys = |by_default: bool, want_off: bool| -> Vec<Value> {
        let pick = |a: Area| OFF_BY_DEFAULT.contains(&a) == by_default && off_now(a) == want_off;
        Area::ALL.into_iter().filter(|&a| pick(a)).map(|a| a.key().into()).collect()
    };
    let (ids, on) = (keys(false, true), keys(true, false));
    let mut out = config.clone();
    let ui = out.entry("ui").or_insert_with(|| Value::Object(Map::new()));
    if !ui.is_object() {
        *ui = Value::Object(Map::new());
    }
    if let Some(ui) = ui.as_object_mut() {
        ui.insert(OFF_KEY.into(), ids.into());
        if !on.is_empty() || ui.contains_key(ON_KEY) {
            ui.insert(ON_KEY.into(), on.into());
        }
    }
    out
}

/// Why an area is not clean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueCode {
    /// Both devices changed the same entry; the device that synced last won. Not "the newer
    /// change": a payload is stamped when it is picked for a sync, not when it was edited (#772).
    Conflict,
    /// The entry's folder is not on this device. Stays synced.
    MissingPath,
    /// No OS keystore here: the area's secrets are neither uploaded nor stored.
    NoKeystore,
    /// One stored secret does not decrypt here, so it was left out of the upload.
    SecretUnreadable,
    /// A login account no device has a claude.ai session for.
    SessionMissing,
}

impl IssueCode {
    /// Did something not sync (red), rather than sync with a caveat (amber)?
    fn is_error(self) -> bool {
        matches!(self, IssueCode::NoKeystore | IssueCode::SecretUnreadable)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub code: IssueCode,
    /// The entry's name as Settings shows it; `None` for the whole area.
    pub label: Option<String>,
    /// For a conflict: whose version was kept.
    pub kept: Option<Side>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AreaFact {
    /// Entries the area holds after the merge.
    pub count: usize,
    pub issues: Vec<Issue>,
    /// This device does not sync the area: no count, no issues.
    pub off: bool,
    /// Theme files that stay on this device this round (too big, no room, their name, #943).
    pub kept_here: usize,
}

/// One fact per area, in [`Area::ALL`] order: `facts[area as usize]`.
pub type AreaFacts = [AreaFact; 8];

/// What one finished sync knew.
#[derive(Clone, Copy)]
pub struct FactsInput<'a> {
    /// The payload this device ended with: applied here and pushed.
    pub merged: &'a Value,
    /// The payload picked from this device's config: shows which secrets did not decrypt.
    pub mine: &'a Value,
    /// The config `mine` came from: tells "had a secret" from "never had one".
    pub config: &'a Map<String, Value>,
    /// The clashes the merge resolved.
    pub conflicts: &'a [Conflict],
    /// Entries whose folder is not on this device: the area (workspaces, favorites or SSH
    /// profiles) and the entry's label.
    pub missing_paths: &'a [(Area, String)],
    /// Whether this device has an OS keystore at all.
    pub keystore: bool,
}

/// `${label}` of an entry's field; `None` where JavaScript has `undefined`.
fn label_of(v: Option<&Value>) -> Option<String> {
    v.map(|v| v.as_str().map_or_else(|| js_string(v), Into::into))
}

fn issue(code: IssueCode, label: Option<String>) -> Issue {
    Issue { code, label, kept: None }
}

/// Counts from the merged payload, issues from the merge and from what this device can do.
pub fn facts(input: &FactsInput) -> AreaFacts {
    let FactsInput { merged, mine, config, conflicts, missing_paths, keystore } = *input;
    let size = |key: &str| merged.get(key).and_then(Value::as_object).map_or(0, Map::len);
    let mut facts: AreaFacts = Default::default();
    for area in Area::ALL {
        facts[area as usize].count = match area {
            Area::Settings => size("settings"),
            Area::Workspaces => list(merged, "workspaces").len(),
            Area::ClaudeAccounts => list(merged, "claudeAccounts").len(),
            Area::ClaudeSessions => size("claudeSessions"),
            Area::SshProfiles => list(merged, "sshProfiles").len(),
            // A payload of schema 3 or older has no groups at all.
            Area::SshGroups => list(merged, "sshGroups").len(),
            Area::Favorites => list(merged, "favorites").len(),
            Area::Themes => list(merged, crate::themes::FIELD).len(),
        };
    }
    for c in conflicts {
        let (area, label) = conflict_target(c, merged);
        let clash = Issue { code: IssueCode::Conflict, label, kept: Some(c.kept_from) };
        facts[area as usize].issues.push(clash);
    }
    for (area, label) in missing_paths {
        facts[*area as usize].issues.push(issue(IssueCode::MissingPath, Some(label.clone())));
    }
    let config = Value::Object(config.clone());
    let secrets = [
        (Area::ClaudeAccounts, "claudeAccounts", "apiKeyEnc", "apiKeyPlain"),
        (Area::SshProfiles, "sshProfiles", "passwordEnc", "passwordPlain"),
    ];
    for (area, key, enc, plain) in secrets {
        let has = |entries: &[Value], field: &str| entries.iter().any(|e| e.get(field).is_some());
        if !keystore {
            // Nothing in the area can be read or stored: said once, not once per entry.
            if has(list(&config, key), enc) || has(list(merged, key), plain) {
                facts[area as usize].issues.push(issue(IssueCode::NoKeystore, None));
            }
            continue;
        }
        // Present locally, picked without its secret: it did not decrypt. An entry not picked at
        // all is another account's, held back (#285).
        let ids = |plain_only: bool| -> Vec<_> {
            let picked = list(mine, key).iter().filter(|e| !plain_only || e.get(plain).is_some());
            picked.map(|e| e.get("id")).collect()
        };
        let (in_mine, picked) = (ids(false), ids(true));
        for entry in list(&config, key) {
            let id = entry.get("id");
            if entry.get(enc).is_some() && in_mine.contains(&id) && !picked.contains(&id) {
                let label = label_of(entry.get("name"));
                facts[area as usize].issues.push(issue(IssueCode::SecretUnreadable, label));
            }
        }
    }
    let sessions = merged.get("claudeSessions");
    for account in list(merged, "claudeAccounts") {
        let id = account.get("id").map_or_else(|| "undefined".into(), js_string);
        let login = account.get("kind").and_then(Value::as_str) == Some("login");
        if login && sessions.and_then(|s| s.get(id.as_str())).is_none() {
            let missing = issue(IssueCode::SessionMissing, label_of(account.get("name")));
            facts[Area::ClaudeSessions as usize].issues.push(missing);
        }
    }
    facts
}

/// The area a reported clash belongs to, and the name it is shown under. A setting's clash is
/// named as Settings names it, else by its key; a list entry's by its name, else its id; a
/// favorite's by its label, a legacy one's (whose label is its path) by the path's last segment,
/// and by nothing when the favorite is gone, never by the path it is keyed by.
fn conflict_target(c: &Conflict, merged: &Value) -> (Area, Option<String>) {
    // The last entry under that key.
    let last = |field: &str, key: &str| {
        list(merged, field).iter().rev().find(|e| e.get(key) == c.id.as_ref())
    };
    let area = match c.field.as_str() {
        "favorites" => {
            let fav = last("favorites", "path").filter(|_| c.id.is_some());
            let label = fav.and_then(|f| {
                let path = f.get("path").map(js_string).unwrap_or_default();
                if f.get("label") == f.get("path") {
                    Some(label_from_cwd(&path))
                } else {
                    label_of(f.get("label"))
                }
            });
            return (Area::Favorites, label);
        }
        "workspaces" => Area::Workspaces,
        // An About's clash (#1091) is its workspace's, shown by the workspace's name.
        trunkr_core::workspace_about::KEY => {
            let name = c.id.as_ref().and_then(|id| {
                list(merged, "workspaces").iter().rev().find(|w| w.get("id") == Some(id))
            });
            let label = name.and_then(|w| label_of(w.get("name"))).or_else(|| {
                c.id.as_ref().filter(|&id| truthy(Some(id))).and_then(|id| label_of(Some(id)))
            });
            return (Area::Workspaces, label);
        }
        "claudeAccounts" => Area::ClaudeAccounts,
        "sshProfiles" => Area::SshProfiles,
        "sshGroups" => Area::SshGroups,
        crate::themes::FIELD => Area::Themes,
        key => {
            let label = trunkr_core::settings_index::setting_label(key).unwrap_or(key);
            return (Area::Settings, Some(label.to_owned()));
        }
    };
    let label = c.id.as_ref().filter(|&id| truthy(Some(id))).and_then(|id| {
        let name = last(&c.field, "id").and_then(|e| e.get("name")).filter(|n| !n.is_null());
        label_of(Some(name.unwrap_or(id)))
    });
    (area, label)
}

/// A row's dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Error,
    Idle,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "error",
            Level::Idle => "idle",
        }
    }
}

/// One area, ready to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub area: Area,
    pub level: Level,
    /// One line, as `12 workspaces` or `3 accounts · 1 secret unreadable`.
    pub summary: String,
    /// The sentences behind the ⓘ; none for a clean row.
    pub details: Vec<String>,
}

fn plural(n: usize, (one, many): (&str, &str)) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The tail of a row's summary, as `2 conflicts`.
fn issue_tail(issues: &[Issue]) -> String {
    let n = |code: IssueCode| issues.iter().filter(|i| i.code == code).count();
    let mut parts = Vec::new();
    if n(IssueCode::Conflict) > 0 {
        parts.push(plural(n(IssueCode::Conflict), ("conflict", "conflicts")));
    }
    if n(IssueCode::MissingPath) > 0 {
        parts.push(format!("{} not on this device", n(IssueCode::MissingPath)));
    }
    if n(IssueCode::NoKeystore) > 0 {
        parts.push("secrets not synced".into());
    }
    if n(IssueCode::SecretUnreadable) > 0 {
        let noun = ("secret unreadable", "secrets unreadable");
        parts.push(plural(n(IssueCode::SecretUnreadable), noun));
    }
    if n(IssueCode::SessionMissing) > 0 {
        parts.push(format!("{} need sign-in", n(IssueCode::SessionMissing)));
    }
    parts.join(" · ")
}

/// The sentence behind the ⓘ for one issue.
pub fn issue_detail(area: Area, issue: &Issue) -> String {
    let what = issue.label.as_ref().map_or_else(|| "An entry".into(), |l| format!("\"{l}\""));
    match issue.code {
        IssueCode::Conflict => {
            // The rule is the sync order, not the edit time (#772).
            let winner = match issue.kept {
                Some(Side::Mine) => "this device",
                Some(Side::Theirs) => "the other device",
                None => "the device that synced last",
            };
            format!(
                "{what} was changed on this device and on another one. The version from {winner} \
                 was kept. The other change is gone."
            )
        }
        IssueCode::MissingPath => format!(
            "{what} points to a folder that does not exist on this device. It stays synced; \
             re-link it below to open it here."
        ),
        IssueCode::NoKeystore => format!(
            "This device has no OS keystore, so saved secrets in {} are neither uploaded nor \
             stored. Everything else in this area synced normally.",
            area.label()
        ),
        IssueCode::SecretUnreadable => format!(
            "The saved secret for {what} could not be decrypted on this device, so it was left \
             out of the upload instead of being overwritten with a blank. Re-enter it to sync it."
        ),
        IssueCode::SessionMissing => format!(
            "{what} has no saved claude.ai login on any of your devices, so it cannot be handed \
             over. Sign in once here."
        ),
    }
}

/// A failed sync's note code in words; an unknown code as it is.
pub fn note_label(note: &str) -> &str {
    match note {
        "rollback" => {
            "the server returned data older than this device already had, so the sync was stopped \
             to protect your data"
        }
        "no-keystore" => "this device has no OS keystore, so secrets were not synced",
        "store-unreadable" => {
            "this device's sync data cannot be read; if a restart does not help, disable sync here"
        }
        "bad-payload" => {
            "the synced data is of a newer version or could not be read; update Trunkr on \
             this device"
        }
        "unauthorized" => "your sign-in expired; sign in again",
        "retry-exhausted" => "another device kept writing at the same time; it will retry",
        "payload-too-large" => {
            "your synced settings are too large for the server to accept; remove a few projects, \
             favorites or theme files"
        }
        "internal" => "an unexpected error interrupted the sync",
        "email-unconfirmed" => "confirm your address first",
        "premium-required" => "it is part of Premium; what changes here stays on this device",
        "vault-reset" => "sync was reset on another device; unlock with the new passphrase",
        other => other,
    }
}

const OFFLINE: &str =
    "The server could not be reached. Nothing was lost. This device retries on its own.";
pub(crate) const RESET: &str = "Unlock with the new passphrase. The settings synced before the reset are \
                     gone. This device keeps its own.";

/// The row every area shows when the whole sync has one state and no area a result.
fn global_row(status: Status, note: Option<&str>) -> Option<(Level, &'static str, Option<String>)> {
    match status {
        Status::Off => Some((Level::Idle, "Sync is off", None)),
        // A reset is a lock this device did not cause: it says so, or the old passphrase just
        // stops working (#605).
        Status::Locked if note == Some("vault-reset") => {
            Some((Level::Warn, "Sync was reset on another device", Some(RESET.into())))
        }
        Status::Locked => Some((Level::Idle, "Locked. Unlock to sync", None)),
        Status::Offline => Some((Level::Warn, "Offline", Some(OFFLINE.into()))),
        Status::Error => {
            let detail = match note.filter(|n| !n.is_empty()) {
                Some(n) => format!("The sync failed: {}.", note_label(n)),
                None => "The sync failed before any area could be reconciled.".into(),
            };
            Some((Level::Error, "Not synced", Some(detail)))
        }
        Status::Synced | Status::Conflict => None,
    }
}

/// One row per area. A whole-sync state paints every row alike; otherwise a row is red if something
/// in it did not sync, amber for a caveat, else green.
pub fn rows(status: Status, areas: Option<&AreaFacts>, note: Option<&str>) -> Vec<Row> {
    let global = global_row(status, note);
    Area::ALL
        .into_iter()
        .map(|area| {
            if let Some((level, summary, detail)) = &global {
                let details = detail.iter().cloned().collect();
                return Row { area, level: *level, summary: (*summary).into(), details };
            }
            let Some(fact) = areas.map(|a| &a[area as usize]) else {
                let summary = "No details yet".into();
                return Row { area, level: Level::Idle, summary, details: vec![] };
            };
            if fact.off {
                return Row { area, level: Level::Idle, summary: "Off".into(), details: vec![] };
            }
            let level = if fact.issues.iter().any(|i| i.code.is_error()) {
                Level::Error
            } else if fact.issues.is_empty() && fact.kept_here == 0 {
                Level::Ok
            } else {
                Level::Warn
            };
            let count = plural(fact.count, area.noun());
            let mut tail = issue_tail(&fact.issues);
            if fact.kept_here > 0 {
                let kept = format!("{} kept here", fact.kept_here);
                tail = if tail.is_empty() { kept } else { format!("{tail} · {kept}") };
            }
            let summary = if tail.is_empty() { count } else { format!("{count} · {tail}") };
            let details = fact.issues.iter().map(|i| issue_detail(area, i)).collect();
            Row { area, level, summary, details }
        })
        .collect()
}

/// The whole report as plain text, for "Copy details" and a bug report.
pub fn format(status: Status, areas: Option<&AreaFacts>, note: Option<&str>) -> String {
    let note = note.filter(|n| !n.is_empty());
    let suffix = note.map(|n| format!(" ({n})")).unwrap_or_default();
    let head = format!("Settings sync status: {}{suffix}", status.as_str());
    let mut lines = vec![head, String::new()];
    for row in rows(status, areas, note) {
        lines.push(format!("[{}] {}: {}", row.level.as_str(), row.area.label(), row.summary));
        lines.extend(row.details.iter().map(|d| format!("    - {d}")));
    }
    lines.join("\n")
}

/// The Sync page's "Claude memory" line (#280): its dot, one short line, the reasons behind its
/// ⓘ. What needs the user comes first; names and counts only, never a path or a note's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLine {
    pub level: Level,
    pub summary: String,
    pub details: Vec<String>,
}

fn names(list: &[String]) -> String {
    list.join(", ")
}

/// [`MemoryLine`] of the last memory round.
pub fn memory_line(m: &MemoryState) -> MemoryLine {
    let line = |level, summary: &str, details: Vec<String>| MemoryLine {
        level,
        summary: summary.into(),
        details,
    };
    if let Some(problem) = m.problem {
        let replace = "Replace with this device's notes to go on.";
        return match problem {
            MemoryProblem::Offline => line(Level::Warn, "Offline", vec![OFFLINE.into()]),
            MemoryProblem::TooLarge => line(
                Level::Error,
                "Too large to sync",
                vec![
                    "The settings synced. The notes are over the server's 4 MiB, so they did not."
                        .into(),
                ],
            ),
            MemoryProblem::Older => line(
                Level::Error,
                "Server's notes are older",
                vec![
                    "The server returned notes older than this device already had. Nothing was \
                      written. Use this device's notes to go on."
                        .into(),
                ],
            ),
            MemoryProblem::Gone => line(
                Level::Warn,
                "Server has no notes",
                vec![
                    "The server holds none of the notes this device synced. Nothing was written. \
                      Use this device's notes to go on."
                        .into(),
                ],
            ),
            MemoryProblem::OtherVault { replace: offer } => {
                let mut why = vec![
                    "The server's notes belong to another vault than this \
                                    device's. Nothing was written or sent."
                        .to_owned(),
                ];
                if offer {
                    why.push(replace.into());
                }
                line(Level::Warn, "Waits for the current vault", why)
            }
            MemoryProblem::Unreadable => line(
                Level::Error,
                "Server's notes do not open",
                vec![format!("Nothing was written or sent. {replace}")],
            ),
            MemoryProblem::Newer => line(
                Level::Error,
                "Update Trunkr",
                vec!["A newer Trunkr synced these notes.".into()],
            ),
            MemoryProblem::NoKeystore => line(
                Level::Idle,
                "Needs an OS keystore",
                vec![
                    "This device has no OS keystore, so its notes cannot be synced safely.".into(),
                ],
            ),
            MemoryProblem::NoRoute => line(
                Level::Error,
                "Notes did not sync",
                vec![
                    "The settings synced. The server does not take Claude memory yet, so the \
                     notes did not. Nothing was written or sent."
                        .into(),
                ],
            ),
            MemoryProblem::Unauthorized => line(Level::Error, "Sign in again", vec![]),
            MemoryProblem::EmailUnconfirmed => {
                line(Level::Error, "Confirm your address first", vec![])
            }
            MemoryProblem::PremiumRequired => line(Level::Error, "Needs Premium", vec![]),
            MemoryProblem::RetryExhausted => line(
                Level::Warn,
                "Retrying",
                vec!["Another device kept writing at the same time. It will retry.".into()],
            ),
            MemoryProblem::Internal => line(
                Level::Error,
                "Not synced",
                vec![
                    "An unexpected error interrupted the sync. If it stays, turn sync off and on \
                     again on this device."
                        .into(),
                ],
            ),
        };
    }
    let mut details = Vec::new();
    for h in &m.held {
        let n = h.notes.len();
        details.push(format!(
            "{} of {} were deleted here: {}. Delete them everywhere, or restore them.",
            plural(n, ("note", "notes")),
            h.bucket.label,
            names(&h.notes)
        ));
    }
    for moved in &m.moved {
        details.push(format!(
            "{} moved to another folder, so its memory is not synced. Sync this folder to join its \
             notes with the {} already synced, on every device.",
            moved.bucket.label, moved.notes
        ));
    }
    for w in &m.waits {
        details.push(match w.wait {
            Wait::Claude => format!("Waits for Claude Code in {}.", w.label),
            Wait::Folder => format!("{} is not read on this device.", w.label),
        });
    }
    if !m.unseen.is_empty() {
        let n = plural(m.unseen.len(), ("note", "notes"));
        details.push(format!("{n} not synced: {}.", names(&m.unseen)));
    }
    if !m.copies.is_empty() {
        details.push(format!(
            "Two versions kept: {}. Claude is asked to merge them.",
            names(&m.copies)
        ));
    }
    if !m.arrived.is_empty() {
        details.push(format!("From other devices: {}.", names(&m.arrived)));
    }
    // A workspace through the picked folder of its own name says nothing new.
    for t in m.through.iter().filter(|t| !t.label.eq_ignore_ascii_case(&t.owner)) {
        details.push(format!("{} is synced through {}.", t.label, t.owner));
    }
    if m.rejoined {
        details.push(
            "This device's record of its last sync could not be opened, so its notes were joined \
             with the synced ones anew. Nothing was deleted: notes deleted since may be back."
                .into(),
        );
    }
    let attention = !m.held.is_empty() || !m.moved.is_empty();
    let caveat = !m.waits.is_empty() || !m.unseen.is_empty() || !m.copies.is_empty() || m.rejoined;
    let level = if attention || caveat { Level::Warn } else { Level::Ok };
    let summary = if let Some(h) = m.held.first() {
        let n: usize = m.held.iter().map(|h| h.notes.len()).sum();
        if m.held.len() == 1 {
            format!("{} of {} deleted here", plural(n, ("note", "notes")), h.bucket.label)
        } else {
            format!("{} deleted here", plural(n, ("note", "notes")))
        }
    } else if let [moved] = m.moved.as_slice() {
        format!("{} moved", moved.bucket.label)
    } else if !m.moved.is_empty() {
        format!("{} moved", plural(m.moved.len(), ("project", "projects")))
    } else if m.workspaces + m.folders == 0 && !m.waits.is_empty() {
        "Waits for Claude Code".into()
    } else {
        let mut places = Vec::new();
        if m.workspaces > 0 {
            places.push(plural(m.workspaces, ("project", "projects")));
        }
        if m.folders > 0 {
            places.push(plural(m.folders, ("folder", "folders")));
        }
        match places.as_slice() {
            [] => "No notes yet".into(),
            _ => format!("{} in {}", plural(m.notes, ("note", "notes")), places.join(" and ")),
        }
    };
    MemoryLine { level, summary, details }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::{Held, MemoryBucket, Moved, Through, Waiting};
    use serde_json::json;

    fn config() -> Map<String, Value> {
        let c = json!({
            "version": 1,
            "settings": {"shell": "system", "theme": "graphite", "fontSize": 14},
            "favorites": [{"label": "proj", "path": "/home/u/proj"}],
            "recents": [],
            "workspaces": [{"id": "w1", "name": "Work", "rootCwd": "/home/u/w"}],
            "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key", "apiKeyEnc": "ENC"}],
            "sshProfiles": [{"id": "s1", "name": "prod", "host": "h", "passwordEnc": "ENC"}],
        });
        c.as_object().unwrap().clone()
    }

    fn payload() -> Value {
        json!({
            "schema": 4,
            "settings": {"theme": "graphite", "fontSize": 14},
            "claudeAccounts": [
                {"id": "a1", "name": "Acct", "kind": "api-key", "apiKeyPlain": "sk-1"},
            ],
            "sshProfiles": [{"id": "s1", "name": "prod", "host": "h", "passwordPlain": "pw"}],
            "workspaces": [{"id": "w1", "name": "Work", "rootCwd": "/home/u/w"}],
            "favorites": [{"label": "proj", "path": "/home/u/proj"}],
            "updatedAt": 100,
        })
    }

    fn with(key: &str, value: Value) -> Value {
        let mut p = payload();
        p[key] = value;
        p
    }

    struct Case {
        merged: Value,
        mine: Option<Value>,
        config: Map<String, Value>,
        conflicts: Vec<Conflict>,
        missing: Vec<(Area, String)>,
        keystore: bool,
    }

    impl Default for Case {
        fn default() -> Case {
            Case {
                merged: payload(),
                mine: None,
                config: config(),
                conflicts: vec![],
                missing: vec![],
                keystore: true,
            }
        }
    }

    impl Case {
        fn facts(&self) -> AreaFacts {
            facts(&FactsInput {
                merged: &self.merged,
                mine: self.mine.as_ref().unwrap_or(&self.merged),
                config: &self.config,
                conflicts: &self.conflicts,
                missing_paths: &self.missing,
                keystore: self.keystore,
            })
        }
    }

    fn conflict(field: &str, id: Option<&str>, kept: Side) -> Conflict {
        Conflict { field: field.into(), id: id.map(|i| json!(i)), kept_from: kept }
    }

    fn issue_(code: IssueCode, label: Option<&str>, kept: Option<Side>) -> Issue {
        Issue { code, label: label.map(Into::into), kept }
    }

    fn of(f: &AreaFacts, area: Area) -> &AreaFact {
        &f[area as usize]
    }

    #[test]
    fn an_area_kept_off_is_listed_in_ui_and_shows_as_off() {
        let c = config();
        assert_eq!(off_areas(&c), [Area::Themes], "only what waits to be switched on");
        let c = set_off(&set_off(&c, Area::SshProfiles, true), Area::Settings, true);
        assert_eq!(c["ui"][OFF_KEY], json!(["settings", "sshProfiles"]));
        assert_eq!(off_areas(&c), [Area::Settings, Area::SshProfiles, Area::Themes]);
        let on = set_off(&c, Area::Settings, false);
        assert_eq!(off_areas(&on), [Area::SshProfiles, Area::Themes]);
        let mut odd = c.clone();
        odd["ui"][OFF_KEY] = json!(["sshProfiles", "nope", 3]);
        let want = [Area::SshProfiles, Area::Themes];
        assert_eq!(off_areas(&odd), want, "an id nobody knows is no area");
        let mut f = Case::default().facts();
        f[Area::SshProfiles as usize].off = true;
        let shown = rows(Status::Synced, Some(&f), None);
        let row = &shown[Area::SshProfiles as usize];
        assert_eq!((row.level, row.summary.as_str()), (Level::Idle, "Off"));
        assert_eq!(shown[Area::Workspaces as usize].summary, "1 project");
    }

    #[test]
    fn theme_files_are_off_until_switched_on() {
        let c = config();
        assert_eq!(off_areas(&c), [Area::Themes]);
        let on = set_off(&c, Area::Themes, false);
        assert_eq!(on["ui"][ON_KEY], json!(["themes"]));
        assert_eq!(on["ui"][OFF_KEY], json!([]), "syncOff does not list it");
        assert!(off_areas(&on).is_empty());
        let other = set_off(&on, Area::Favorites, true);
        // Nothing makes a favorite: without one the area is not listed, but for one kept off.
        let none = |c: &Map<String, Value>| {
            let mut c = c.clone();
            c.remove("favorites");
            shown_areas(&c).contains(&Area::Favorites)
        };
        assert_eq!((none(&on), none(&other)), (false, true));
        assert!(shown_areas(&on).contains(&Area::Favorites), "one of an earlier version");
        assert_eq!(other["ui"][ON_KEY], json!(["themes"]), "another switch keeps it on");
        let off = set_off(&other, Area::Themes, true);
        assert_eq!(off["ui"][ON_KEY], json!([]));
        assert_eq!(off_areas(&off), [Area::Favorites, Area::Themes]);
        assert!(set_off(&c, Area::Favorites, true)["ui"].get(ON_KEY).is_none(), "untouched");
    }

    #[test]
    fn the_themes_row_counts_theme_files_and_what_stays_here() {
        let mut case = Case::default();
        case.merged["themes"] = json!([{"id": "a", "text": "{}"}, {"id": "b", "text": "{}"}]);
        assert_eq!(of(&case.facts(), Area::Themes).count, 2);
        let mut f = case.facts();
        f[Area::Themes as usize].kept_here = 3;
        let shown = rows(Status::Synced, Some(&f), None);
        let row = &shown[Area::Themes as usize];
        let want = (Level::Warn, "2 theme files · 3 kept here");
        assert_eq!((row.level, row.summary.as_str()), want);
        assert_eq!(Area::Themes.label(), "Theme files");
    }

    #[test]
    fn a_clean_round_counts_every_area_and_reports_nothing() {
        let f = Case::default().facts();
        let counts: Vec<usize> = Area::ALL.iter().map(|&a| of(&f, a).count).collect();
        // Settings, workspaces, accounts, logins, profiles, groups (none before schema 4),
        // favorites, theme files.
        assert_eq!(counts, [2, 1, 1, 0, 1, 0, 1, 0]);
        assert!(f.iter().all(|a| a.issues.is_empty()), "{f:?}");
    }

    #[test]
    fn a_list_conflict_goes_to_its_area_under_the_entry_name() {
        let conflicts = vec![conflict("workspaces", Some("w1"), Side::Mine)];
        let f = Case { conflicts, ..Case::default() }.facts();
        let expected = issue_(IssueCode::Conflict, Some("Work"), Some(Side::Mine));
        assert_eq!(of(&f, Area::Workspaces).issues, [expected]);
        assert!(of(&f, Area::Settings).issues.is_empty());
        // An entry the merge dropped is named by its id.
        let conflicts = vec![conflict("workspaces", Some("w9"), Side::Theirs)];
        let f = Case { conflicts, ..Case::default() }.facts();
        let expected = issue_(IssueCode::Conflict, Some("w9"), Some(Side::Theirs));
        assert_eq!(of(&f, Area::Workspaces).issues, [expected]);
    }

    #[test]
    fn a_group_conflict_goes_to_ssh_groups_not_to_settings() {
        let group = json!({"id": "g1", "name": "Site A", "memberIds": ["s1"]});
        let merged = with("sshGroups", json!([group]));
        let conflicts = vec![conflict("sshGroups", Some("g1"), Side::Mine)];
        let f = Case { merged, conflicts, ..Case::default() }.facts();
        assert_eq!(of(&f, Area::SshGroups).count, 1);
        let expected = issue_(IssueCode::Conflict, Some("Site A"), Some(Side::Mine));
        assert_eq!(of(&f, Area::SshGroups).issues, [expected]);
        assert!(of(&f, Area::Settings).issues.is_empty());
    }

    #[test]
    fn a_setting_conflict_goes_to_settings_under_the_name_settings_shows() {
        let named =
            [("fontSize", "Font size"), ("theme", "Theme"), ("pulse", "When an agent needs you")];
        // One no row shows, spelled like an Object.prototype member: still a setting, by its key.
        for (key, name) in named.into_iter().chain([("constructor", "constructor")]) {
            let conflicts = vec![conflict(key, None, Side::Mine)];
            let f = Case { conflicts, ..Case::default() }.facts();
            let expected = issue_(IssueCode::Conflict, Some(name), Some(Side::Mine));
            assert_eq!(of(&f, Area::Settings).issues, [expected]);
        }
    }

    #[test]
    fn a_favorite_conflict_never_shows_its_path() {
        let id = Some("/home/u/proj");
        let f = Case { conflicts: vec![conflict("favorites", id, Side::Mine)], ..Case::default() }
            .facts();
        let expected = issue_(IssueCode::Conflict, Some("proj"), Some(Side::Mine));
        assert_eq!(of(&f, Area::Favorites).issues, [expected]);
        // Gone from the merge: no label at all rather than the path (#773).
        let gone = Case {
            merged: with("favorites", json!([])),
            conflicts: vec![conflict("favorites", Some("/home/u/gone"), Side::Mine)],
            ..Case::default()
        };
        let expected = issue_(IssueCode::Conflict, None, Some(Side::Mine));
        assert_eq!(of(&gone.facts(), Area::Favorites).issues, [expected]);
    }

    #[test]
    fn a_legacy_favorite_whose_label_is_its_path_shows_the_last_segment() {
        let secret = "/Users/someone/clients/acme-takeover";
        let legacy = Case {
            merged: with("favorites", json!([{"label": secret, "path": secret}])),
            conflicts: vec![conflict("favorites", Some(secret), Side::Mine)],
            ..Case::default()
        };
        let f = legacy.facts();
        let expected = issue_(IssueCode::Conflict, Some("acme-takeover"), Some(Side::Mine));
        assert_eq!(of(&f, Area::Favorites).issues, [expected]);
        let text = format(Status::Conflict, Some(&f), None);
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains("acme-takeover"), "{text}");
        let modern = Case {
            merged: with("favorites", json!([{"label": "Acme", "path": secret}])),
            conflicts: vec![conflict("favorites", Some(secret), Side::Theirs)],
            ..Case::default()
        };
        let f = modern.facts();
        let expected = issue_(IssueCode::Conflict, Some("Acme"), Some(Side::Theirs));
        assert_eq!(of(&f, Area::Favorites).issues, [expected]);
        assert!(!format(Status::Conflict, Some(&f), None).contains(secret));
    }

    #[test]
    fn a_missing_path_goes_to_the_area_it_came_from() {
        let missing = vec![(Area::Workspaces, "Work".into()), (Area::Favorites, "proj".into())];
        let f = Case { missing, ..Case::default() }.facts();
        let work = issue_(IssueCode::MissingPath, Some("Work"), None);
        assert_eq!(of(&f, Area::Workspaces).issues, [work]);
        let proj = issue_(IssueCode::MissingPath, Some("proj"), None);
        assert_eq!(of(&f, Area::Favorites).issues, [proj]);
        assert!(of(&f, Area::SshProfiles).issues.is_empty());
    }

    #[test]
    fn no_keystore_is_said_once_per_area_and_only_where_secrets_are() {
        let mut config = config();
        config["claudeAccounts"] = json!([
            {"id": "a1", "name": "One", "kind": "api-key", "apiKeyEnc": "ENC"},
            {"id": "a2", "name": "Two", "kind": "api-key", "apiKeyEnc": "ENC"},
        ]);
        let f = Case { keystore: false, config, ..Case::default() }.facts();
        let none = || issue_(IssueCode::NoKeystore, None, None);
        assert_eq!(of(&f, Area::ClaudeAccounts).issues, [none()]);
        assert_eq!(of(&f, Area::SshProfiles).issues, [none()]);

        let login = json!([{"id": "a1", "name": "Acct", "kind": "login"}]);
        let mut config = self::config();
        config["claudeAccounts"] = login.clone();
        config["sshProfiles"] = json!([]);
        let mut merged = with("claudeAccounts", login);
        merged["sshProfiles"] = json!([]);
        let f = Case { keystore: false, config, merged, ..Case::default() }.facts();
        assert!(of(&f, Area::ClaudeAccounts).issues.is_empty());
        assert!(of(&f, Area::SshProfiles).issues.is_empty());
    }

    #[test]
    fn a_secret_that_did_not_decrypt_is_flagged_and_one_never_set_is_not() {
        let mine = with("claudeAccounts", json!([{"id": "a1", "name": "Acct", "kind": "api-key"}]));
        let f = Case { mine: Some(mine), ..Case::default() }.facts();
        let unreadable = issue_(IssueCode::SecretUnreadable, Some("Acct"), None);
        assert_eq!(of(&f, Area::ClaudeAccounts).issues, [unreadable]);

        let login = json!([{"id": "a1", "name": "Acct", "kind": "login"}]);
        let mut config = config();
        config["claudeAccounts"] = login.clone();
        let mut merged = with("claudeAccounts", login.clone());
        merged["claudeSessions"] = json!({"a1": "{}"});
        let mine = with("claudeAccounts", login);
        let f = Case { config, merged, mine: Some(mine), ..Case::default() }.facts();
        assert!(of(&f, Area::ClaudeAccounts).issues.is_empty(), "{f:?}");

        // Held back whole (another account's entry, #285): not picked, so not unreadable.
        let mine = with("claudeAccounts", json!([]));
        let f = Case { mine: Some(mine), ..Case::default() }.facts();
        assert!(of(&f, Area::ClaudeAccounts).issues.is_empty(), "{f:?}");
    }

    #[test]
    fn a_login_without_a_session_on_any_device_needs_a_sign_in() {
        let mut merged = with(
            "claudeAccounts",
            json!([
                {"id": "a1", "name": "Seeded", "kind": "login"},
                {"id": "a2", "name": "Fresh", "kind": "login"},
                {"id": "a3", "name": "Key", "kind": "api-key", "apiKeyPlain": "sk"},
            ]),
        );
        merged["claudeSessions"] = json!({"a1": r#"{"t":1}"#});
        let f = Case { merged, ..Case::default() }.facts();
        assert_eq!(of(&f, Area::ClaudeSessions).count, 1);
        let fresh = issue_(IssueCode::SessionMissing, Some("Fresh"), None);
        assert_eq!(of(&f, Area::ClaudeSessions).issues, [fresh]);
    }

    fn row(rows: &[Row], area: Area) -> &Row {
        rows.iter().find(|r| r.area == area).unwrap()
    }

    #[test]
    fn a_clean_round_is_green_everywhere() {
        let f = Case::default().facts();
        let rows = rows(Status::Synced, Some(&f), None);
        assert!(rows.iter().all(|r| r.level == Level::Ok && r.details.is_empty()), "{rows:?}");
        assert_eq!(row(&rows, Area::Workspaces).summary, "1 project");
    }

    #[test]
    fn a_caveat_is_amber_and_what_did_not_sync_is_red() {
        let mine = with("claudeAccounts", json!([{"id": "a1", "name": "Acct", "kind": "api-key"}]));
        let conflicts = vec![conflict("workspaces", Some("w1"), Side::Mine)];
        let f = Case { mine: Some(mine), conflicts, ..Case::default() }.facts();
        let rows = rows(Status::Conflict, Some(&f), None);
        let ws = row(&rows, Area::Workspaces);
        assert_eq!(ws.level, Level::Warn);
        assert_eq!(ws.summary, "1 project · 1 conflict");
        assert!(ws.details[0].contains("\"Work\""), "{ws:?}");
        assert!(ws.details[0].contains("this device was kept"), "{ws:?}");
        let acct = row(&rows, Area::ClaudeAccounts);
        assert_eq!(acct.level, Level::Error);
        assert!(acct.summary.contains("secret unreadable"), "{acct:?}");
        assert_eq!(row(&rows, Area::Favorites).level, Level::Ok);
    }

    #[test]
    fn an_error_outranks_a_warning_in_the_same_area() {
        let conflicts = vec![conflict("claudeAccounts", Some("a1"), Side::Mine)];
        let f = Case { keystore: false, conflicts, ..Case::default() }.facts();
        let rows = rows(Status::Synced, Some(&f), None);
        assert_eq!(row(&rows, Area::ClaudeAccounts).level, Level::Error);
    }

    #[test]
    fn a_whole_sync_state_paints_every_row() {
        let states = [
            (Status::Off, Level::Idle),
            (Status::Locked, Level::Idle),
            (Status::Offline, Level::Warn),
            (Status::Error, Level::Error),
        ];
        for (status, level) in states {
            let rows = rows(status, None, None);
            assert_eq!(rows.len(), Area::ALL.len());
            assert!(rows.iter().all(|r| r.level == level), "{status:?}: {rows:?}");
        }
    }

    #[test]
    fn a_failed_sync_says_why_in_words_not_the_code() {
        let rows = rows(Status::Error, None, Some("rollback"));
        assert!(rows[0].details[0].contains("older than this device"), "{rows:?}");
        assert!(!rows[0].details[0].contains("rollback"), "{rows:?}");
    }

    #[test]
    fn a_reset_on_another_device_is_not_an_ordinary_lock() {
        let plain = rows(Status::Locked, None, None);
        assert_eq!(plain[0].summary, "Locked. Unlock to sync");
        assert_eq!(plain[0].level, Level::Idle);
        let reset = rows(Status::Locked, None, Some("vault-reset"));
        assert!(reset[0].summary.contains("reset on another device"), "{reset:?}");
        assert_eq!(reset[0].level, Level::Warn);
        let details = reset[0].details.join(" ");
        assert!(details.contains("new passphrase"), "{details}");
        assert!(!details.contains("vault-reset"), "{details}");
    }

    #[test]
    fn without_facts_a_row_stays_neutral() {
        let rows = rows(Status::Synced, None, None);
        assert!(rows.iter().all(|r| r.level == Level::Idle), "{rows:?}");
        assert_eq!(rows[0].summary, "No details yet");
    }

    #[test]
    fn the_copied_dump_holds_no_path_and_no_secret() {
        let case = Case {
            conflicts: vec![
                conflict("workspaces", Some("w1"), Side::Mine),
                conflict("favorites", Some("/home/u/proj"), Side::Mine),
            ],
            missing: vec![(Area::Workspaces, "Work".into())],
            ..Case::default()
        };
        let text = format(Status::Conflict, Some(&case.facts()), None);
        assert!(text.starts_with("Settings sync status: conflict\n\n"), "{text}");
        let line = "[warn] Projects: 1 project · 1 conflict · 1 not on this device";
        assert!(text.contains(line), "{text}");
        assert!(text.contains("[warn] Favorites"), "{text}");
        assert!(!text.contains("sk-1") && !text.contains("/home/u/"), "{text}");
        let noted = format(Status::Error, None, Some("internal"));
        assert!(noted.starts_with("Settings sync status: error (internal)\n"), "{noted}");
    }

    fn bucket(label: &str) -> MemoryBucket {
        MemoryBucket { key: "ws:w".into(), profile: "default".into(), label: label.into() }
    }

    #[test]
    fn the_memory_line_counts_what_synced_and_names_what_came_in() {
        let m = MemoryState { notes: 92, workspaces: 4, ..MemoryState::default() };
        let line = memory_line(&m);
        assert_eq!((line.level, line.summary.as_str()), (Level::Ok, "92 notes in 4 projects"));
        assert!(line.details.is_empty());
        let m = MemoryState {
            notes: 1,
            workspaces: 1,
            folders: 1,
            arrived: vec!["role.md".into()],
            through: vec![
                Through {
                    key: "ws:x".into(),
                    label: "Fix".into(),
                    owner: "App".into(),
                    owner_key: "ws:a".into(),
                },
                // A workspace through the picked folder of its own name: nothing to say.
                Through {
                    key: "ws:n".into(),
                    label: "Notes".into(),
                    owner: "notes".into(),
                    owner_key: "folder:~/notes".into(),
                },
            ],
            ..MemoryState::default()
        };
        let line = memory_line(&m);
        assert_eq!(
            (line.level, line.summary.as_str()),
            (Level::Ok, "1 note in 1 project and 1 folder")
        );
        assert_eq!(line.details, ["From other devices: role.md.", "Fix is synced through App."]);
        let none = memory_line(&MemoryState { workspaces: 1, ..MemoryState::default() });
        assert_eq!(none.summary, "0 notes in 1 project");
        assert_eq!(memory_line(&MemoryState::default()).summary, "No notes yet");
    }

    #[test]
    fn the_memory_line_puts_what_needs_the_user_first() {
        let held = Held { bucket: bucket("App"), notes: vec!["a.md".into(), "b.md".into()] };
        let moved = Moved { bucket: bucket("Docs"), notes: 30, asked: false };
        let m = MemoryState {
            notes: 9,
            workspaces: 2,
            held: vec![held],
            moved: vec![moved],
            waits: vec![Waiting { key: "ws:s".into(), label: "Site".into(), wait: Wait::Claude }],
            unseen: vec!["big.md".into()],
            copies: vec!["plan-conflict-0a1b2c3d.md".into()],
            ..MemoryState::default()
        };
        let line = memory_line(&m);
        assert_eq!(
            (line.level, line.summary.as_str()),
            (Level::Warn, "2 notes of App deleted here")
        );
        assert_eq!(
            line.details,
            [
                "2 notes of App were deleted here: a.md, b.md. Delete them everywhere, or restore \
                 them.",
                "Docs moved to another folder, so its memory is not synced. Sync this folder to \
                 join its notes with the 30 already synced, on every device.",
                "Waits for Claude Code in Site.",
                "1 note not synced: big.md.",
                "Two versions kept: plan-conflict-0a1b2c3d.md. Claude is asked to merge them.",
            ]
        );
        let m = MemoryState {
            moved: vec![Moved { bucket: bucket("Docs"), notes: 1, asked: true }],
            ..m
        };
        let m = MemoryState { held: vec![], ..m };
        assert_eq!(memory_line(&m).summary, "Docs moved");
        let waits = MemoryState {
            waits: vec![Waiting { key: "ws:s".into(), label: "Site".into(), wait: Wait::Folder }],
            ..MemoryState::default()
        };
        let line = memory_line(&waits);
        assert_eq!((line.level, line.summary.as_str()), (Level::Warn, "Waits for Claude Code"));
        assert_eq!(line.details, ["Site is not read on this device."]);
    }

    /// #888: after a base that no longer opened, the tooltip says that the notes were joined anew
    /// and that deleted ones may be back.
    #[test]
    fn the_memory_line_says_that_a_lost_base_joined_the_notes_anew() {
        let m = MemoryState { notes: 3, workspaces: 1, rejoined: true, ..MemoryState::default() };
        let line = memory_line(&m);
        assert_eq!((line.level, line.summary.as_str()), (Level::Warn, "3 notes in 1 project"));
        let [why] = line.details.as_slice() else { panic!("one reason: {line:?}") };
        assert!(why.contains("Nothing was deleted"), "{why}");
        assert!(why.ends_with("may be back."), "{why}");
        let plain = MemoryState { rejoined: false, ..m };
        assert!(memory_line(&plain).details.is_empty());
    }

    /// #888: a server without the memory route did not sync the notes, and nothing in the line
    /// offers to go on from this device's.
    #[test]
    fn the_memory_line_says_that_a_server_without_the_route_synced_no_notes() {
        let m = MemoryState { problem: Some(MemoryProblem::NoRoute), ..MemoryState::default() };
        let line = memory_line(&m);
        assert_eq!((line.level, line.summary.as_str()), (Level::Error, "Notes did not sync"));
        assert!(!line.details.concat().contains("this device's notes"), "{line:?}");
    }

    #[test]
    fn the_memory_line_says_why_a_round_stopped_and_how_to_go_on() {
        let say = |problem| {
            memory_line(&MemoryState {
                notes: 5,
                workspaces: 1,
                problem: Some(problem),
                ..MemoryState::default()
            })
        };
        let older = say(MemoryProblem::Older);
        assert_eq!(
            (older.level, older.summary.as_str()),
            (Level::Error, "Server's notes are older")
        );
        assert!(older.details[0].ends_with("Use this device's notes to go on."));
        let gone = say(MemoryProblem::Gone);
        assert_eq!(gone.summary, "Server has no notes");
        assert!(gone.details[0].ends_with("Use this device's notes to go on."));
        let other = say(MemoryProblem::OtherVault { replace: true });
        assert_eq!(other.details.len(), 2);
        assert!(other.details[1].starts_with("Replace with this device's notes"));
        assert_eq!(say(MemoryProblem::OtherVault { replace: false }).details.len(), 1);
        let large = say(MemoryProblem::TooLarge);
        assert!(large.details[0].starts_with("The settings synced."), "{large:?}");
        assert_eq!(say(MemoryProblem::Offline).level, Level::Warn);
        assert_eq!(say(MemoryProblem::Newer).summary, "Update Trunkr");
        assert_eq!(say(MemoryProblem::NoKeystore).level, Level::Idle);
        // One short line each.
        let all = [
            MemoryProblem::Offline,
            MemoryProblem::Unauthorized,
            MemoryProblem::EmailUnconfirmed,
            MemoryProblem::PremiumRequired,
            MemoryProblem::TooLarge,
            MemoryProblem::RetryExhausted,
            MemoryProblem::Older,
            MemoryProblem::Gone,
            MemoryProblem::OtherVault { replace: true },
            MemoryProblem::Unreadable,
            MemoryProblem::Newer,
            MemoryProblem::NoKeystore,
            MemoryProblem::NoRoute,
            MemoryProblem::Internal,
        ];
        for p in all {
            assert!(say(p).summary.len() <= 30, "{p:?}: {}", say(p).summary);
        }
    }
}
