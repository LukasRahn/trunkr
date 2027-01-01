//! The Settings Sync section's words and shape, UI-free: the status line, which buttons a state
//! offers, the details toggle, the passphrase checks of the dialogs and the one table a failed
//! setup or reset is told through.

use crate::manager::{
    Held, MemoryProblem, MemoryState, Moved, Note, SetupError, SyncState, UnlockError, key_label,
};
use crate::recovery::{PASSPHRASE_MIN, PassphraseError, passphrase_error};
use crate::report::{self, Area, Level, Status};
use serde_json::Map;
use trunkr_account::copy::{SYNC_NEEDS_PREMIUM, SyncShown};
use trunkr_pulse::memory::sync::{Key, Wait};

/// Which flow failed: each has its own codes and its own fallback line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Setup,
    Reset,
}

/// The one short line for a failed setup or reset. A code the flow has no line for (the
/// account changed meanwhile, the other flow's code) gets the flow's generic line.
pub fn setup_error_text(flow: Flow, error: SetupError) -> String {
    let shared = match error {
        SetupError::Network => {
            Some("Could not reach the sync server. Check your connection and try again".into())
        }
        SetupError::TooLarge => Some(
            "Your settings are too large for the sync server to accept. Remove a few projects and \
             try again"
                .into(),
        ),
        SetupError::Passphrase(PassphraseError::TooShort) => {
            Some(format!("Passphrase must be at least {PASSPHRASE_MIN} characters"))
        }
        SetupError::Passphrase(PassphraseError::TooCommon) => {
            Some("That passphrase is too easy to guess. Pick something else".into())
        }
        SetupError::EmailUnconfirmed => Some("Confirm your address first".into()),
        SetupError::PremiumRequired => Some(SYNC_NEEDS_PREMIUM.into()),
        // The vault was rolled back rather than left half made, so a retry is safe.
        SetupError::PersistFailed => {
            Some("Could not save sync to this device. Check disk space and try again".into())
        }
        _ => None,
    };
    let own = match (flow, error) {
        (Flow::Setup, SetupError::AlreadySetup) => Some("Sync is already set up on this device"),
        (Flow::Setup, SetupError::VaultExists) => {
            Some("This account already has sync set up. Use Unlock instead")
        }
        (Flow::Reset, SetupError::BadCredentials) => Some("That account password is not correct"),
        (Flow::Reset, SetupError::PassphraseIsPassword) => {
            Some("Pick a passphrase other than your account password")
        }
        (Flow::Reset, SetupError::ReauthRequired) => Some("Sign in again, then retry the reset"),
        (Flow::Reset, SetupError::NotSignedIn) => Some("Sign in to reset sync"),
        _ => None,
    };
    let fallback = match flow {
        Flow::Setup => "Could not set up sync",
        Flow::Reset => "Could not reset sync",
    };
    shared.or(own.map(Into::into)).unwrap_or_else(|| fallback.into())
}

/// Why the unlock dialog did not unlock.
pub fn unlock_error_text(error: UnlockError) -> &'static str {
    match error {
        UnlockError::Refused => "Could not unlock. Check your passphrase or recovery key",
        UnlockError::Unreachable => "Server unreachable. Check your connection",
        UnlockError::SignedOut => "Sign in again",
    }
}

/// The section's status line. `when` renders the last sync's time.
pub fn status_label(state: &SyncState, signed_out: bool, when: impl Fn(u64) -> String) -> String {
    if signed_out {
        return "Not signed in".into();
    }
    match state.status {
        Status::Off => "Sync off".into(),
        Status::Locked if state.note == Some(Note::VaultReset) => {
            "Sync was reset: unlock again".into()
        }
        Status::Locked => "Locked: unlock to sync".into(),
        Status::Synced => {
            state.last_synced_at.map_or("Synced".into(), |at| format!("Synced \u{b7} {}", when(at)))
        }
        Status::Conflict => "Conflict, review below".into(),
        Status::Offline => "Offline, will retry".into(),
        // A few words; the reason is [`status_tip`] (#1038).
        Status::Error => match state.note {
            // The account settings say how (#635): one line, as there.
            Some(Note::EmailUnconfirmed) => "Confirm your address first".into(),
            Some(Note::PremiumRequired) => "Needs Premium".into(),
            Some(Note::BadPayload) => "Needs a newer version".into(),
            Some(Note::Unauthorized) => "Sign in again".into(),
            Some(Note::PayloadTooLarge) => "Too large to sync".into(),
            Some(Note::Rollback) => "Stopped to protect data".into(),
            Some(Note::RetryExhausted) => "Busy, will retry".into(),
            Some(Note::StoreUnreadable) => "Can't read sync data".into(),
            _ => "Sync error".into(),
        },
    }
}

/// The status line's tooltip: the whole reason behind a short error, `None` where the line says
/// it all.
pub fn status_tip(state: &SyncState, signed_out: bool) -> Option<String> {
    if signed_out {
        return None;
    }
    match (state.status, state.note) {
        (Status::Error, Some(Note::EmailUnconfirmed)) => None,
        (Status::Error, Some(n)) => Some(sentence(report::note_label(n.as_str()))),
        (Status::Error, None) => Some("The sync failed. It retries on its own.".into()),
        (Status::Offline, _) => {
            Some("The server could not be reached. Nothing was lost. It retries on its own.".into())
        }
        (Status::Locked, Some(Note::VaultReset)) => Some(report::RESET.into()),
        _ => None,
    }
}

/// A note's label as a sentence of its own: capitalised, ending in a full stop.
fn sentence(label: &str) -> String {
    let mut chars = label.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{}.", chars.as_str())
}

/// How the status line is marked: red for an error, amber while offline or a conflict waits.
pub fn status_level(state: &SyncState, signed_out: bool) -> Level {
    if signed_out {
        return Level::Idle;
    }
    match state.status {
        Status::Error => Level::Error,
        Status::Offline | Status::Conflict => Level::Warn,
        Status::Locked if state.note == Some(Note::VaultReset) => Level::Warn,
        Status::Synced => Level::Ok,
        Status::Off | Status::Locked => Level::Idle,
    }
}

/// What the account button's line says about sync; `None` = off.
pub fn shown(state: &SyncState) -> Option<SyncShown> {
    match state.status {
        Status::Off => None,
        Status::Locked => Some(SyncShown::Locked),
        Status::Synced => Some(SyncShown::Synced(state.last_synced_at.map(|t| t as i64))),
        Status::Conflict => Some(SyncShown::Conflict),
        Status::Offline => Some(SyncShown::Offline),
        Status::Error => Some(SyncShown::Error),
    }
}

/// The breakdown toggle. Closed, it carries the one bit otherwise hidden behind it: how many
/// areas need attention.
pub fn details_toggle_label(open: bool, trouble: usize) -> String {
    match (open, trouble) {
        (true, _) => "Hide details".into(),
        (false, 0) => "Show what synced".into(),
        (false, 1) => "Show what synced (1 needs attention)".into(),
        (false, n) => format!("Show what synced ({n} need attention)"),
    }
}

/// Which parts of the section a state shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Signed out: only the sign-in offer, no sync buttons.
    pub sign_in: bool,
    pub setup: bool,
    pub unlock: bool,
    /// "Sync now", or "Try again" after a round that did not land.
    pub now: Option<&'static str>,
    pub disable: bool,
    pub trust: bool,
    /// "Lost your passphrase and recovery key?": never beside a working vault.
    pub reset: bool,
    pub details: bool,
    /// Areas in trouble, counted only when the areas have a result of their own: a whole-sync
    /// failure paints every row alike, and that is one problem, not seven.
    pub trouble: usize,
    /// Any row warns: the details then offer Copy and Report.
    pub any_trouble: bool,
}

/// `unlock_failed`: an unlock just failed while off, a fresh device's version of a locked vault.
pub fn section(state: &SyncState, signed_out: bool, unlock_failed: bool) -> Section {
    let st = state.status;
    let unlocked =
        matches!(st, Status::Synced | Status::Conflict | Status::Offline | Status::Error);
    let rows = report::rows(st, state.areas.as_ref(), state.note.map(|n| n.as_str()));
    let bad = |l: Level| matches!(l, Level::Warn | Level::Error);
    let trouble =
        if state.areas.is_some() { rows.iter().filter(|r| bad(r.level)).count() } else { 0 };
    let on = !signed_out;
    // Without a vault key a round does nothing: only a restart reads the store again.
    let can_sync = unlocked && state.note != Some(Note::StoreUnreadable);
    Section {
        sign_in: signed_out,
        setup: on && st == Status::Off,
        unlock: on && matches!(st, Status::Off | Status::Locked),
        now: (on && can_sync).then_some(if matches!(st, Status::Error | Status::Offline) {
            "Try again"
        } else {
            "Sync now"
        }),
        disable: on && st != Status::Off,
        trust: on && matches!(st, Status::Synced | Status::Conflict),
        reset: on && (st == Status::Locked || (st == Status::Off && unlock_failed)),
        details: st != Status::Off,
        trouble,
        any_trouble: rows.iter().any(|r| bad(r.level)),
    }
}

/// The entries another account's sync brought in (`SyncState::foreign`, #285), as the question
/// about them says it.
pub fn foreign_label(n: usize) -> String {
    match n {
        1 => "1 entry came from another account".into(),
        n => format!("{n} entries came from another account"),
    }
}

/// What that question and its row explain on hover.
pub const FOREIGN_TIP: &str = "They came in by sync while another Trunkr account was signed in, \
     and stay out of this account's sync until you choose. Keep: they sync with this account. \
     Remove: they are deleted from this device. Entries made on this device are never held back.";

/// What Settings Sync says while [`SyncState::held_back`] has entries (#858).
pub const HELD_BACK_LABEL: &str = "Some entries held back";

/// What that row explains on hover: the file it waits for.
pub const HELD_BACK_TIP: &str = "Trunkr could not read sync-origins.json in its data folder, \
     which records the account each synced entry came from. Until it can, entries made on this \
     device stay out of sync.";

/// One row of "Sync on this device" (#395): an area and its switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaSwitch {
    pub area: Area,
    pub on: bool,
    /// `Some(parent_on)`: indented under the area above it and greyed out while that one is off
    /// (Claude logins under Claude accounts: the manager holds the logins back without them).
    pub under: Option<bool>,
}

/// The switches of "Sync on this device" for the areas `shown` ([`report::shown_areas`]), of which
/// `off` are kept off on this device.
pub fn area_switches(shown: &[Area], off: &[Area]) -> Vec<AreaSwitch> {
    let accounts = !off.contains(&Area::ClaudeAccounts);
    let switch = |area: Area| AreaSwitch {
        area,
        on: !off.contains(&area),
        under: (area == Area::ClaudeSessions).then_some(accounts),
    };
    shown.iter().copied().map(switch).collect()
}

/// The heading's value: "All", or how many areas this device syncs ("6 of 8"). Claude logins
/// count only while Claude accounts sync too.
pub fn areas_on_label(shown: &[Area], off: &[Area]) -> String {
    let switches = area_switches(shown, off);
    let syncing = switches.iter().filter(|s| s.on && s.under != Some(false)).count();
    if syncing == switches.len() {
        "All".into()
    } else {
        format!("{syncing} of {}", switches.len())
    }
}

/// The switch in a project's menu and the memory panel's (#280): ✓ while this device
/// syncs that memory folder's notes.
pub const MEMORY_SWITCH: &str = "Sync Claude memory";

/// What the switch explains on hover where it can be switched.
pub const MEMORY_SWITCH_TIP: &str = "Claude Code's memory notes for this folder sync through \
     Settings Sync, end-to-end encrypted. On this device only: every device chooses for itself.";

/// The memory panel's switch for a memory folder that cannot be picked: its project folder is not
/// known here, or does not lead back to it.
pub const MEMORY_SWITCH_NO_FOLDER: &str = "Trunkr does not know this memory's folder on this \
     device, so it cannot sync it. Open a project in that folder and switch it on there.";

/// Why "Sync Claude memory" cannot be switched here, as its tooltip says it; `None` where it can.
/// `keystore`: this device has one (the record of what synced is sealed with it). The notes go
/// with a settings round, so they need what "Sync now" needs ([`section`]).
pub fn memory_switch_block(
    state: &SyncState,
    signed_out: bool,
    keystore: bool,
) -> Option<&'static str> {
    if !keystore {
        return Some("This device has no OS keystore, so its notes cannot be synced safely.");
    }
    if signed_out {
        return Some("Sign in and set up Settings Sync first: the notes sync through it.");
    }
    match state.status {
        Status::Off => Some("Set up Settings Sync first: the notes sync through it."),
        Status::Locked => Some("Unlock Settings Sync first: the notes sync through it."),
        _ if state.note == Some(Note::StoreUnreadable) => {
            Some("Settings Sync could not read its data on this device. Restart Trunkr.")
        }
        _ => None,
    }
}

/// What a click on one of the "Claude memory" line's questions does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryAction {
    /// The deletes held for a bucket go to every device (`delete`), or its notes come back here.
    SettleHeld { held: Held, delete: bool },
    /// A moved bucket's memory syncs in its new folder, behind [`moved_question`]'s confirm.
    SyncMoved(Moved),
    /// A folder another device picked syncs here too.
    SyncHere(String),
    /// A picked folder that is elsewhere on this device is shown its place here.
    Relink(String),
    /// A picked folder that is not on this device syncs here no more.
    StopHere(String),
    /// A round that goes on from this device's notes.
    UseMine,
    /// A round that puts this device's notes in the server's place, behind a confirm.
    Replace,
}

/// One question under the Sync page's "Claude memory" line: one short line and its buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAsk {
    pub text: String,
    pub actions: Vec<(&'static str, MemoryAction)>,
}

/// "Use this device's notes": the way on where the server's notes are older or gone.
pub const USE_MINE: &str = "Use this device's notes";
/// The way on where the server's notes are another vault's or do not open.
pub const REPLACE: &str = "Replace with this device's notes";
/// What [`REPLACE`]'s confirm says.
pub const REPLACE_BODY: &str = "The server's notes are replaced with this device's. The other \
     devices keep their notes and join them again.";
pub const SYNC_HERE: &str = "Sync here";
pub const RELINK: &str = "Re-link\u{2026}";

/// The questions the last memory round left (#280), in the order the line names them. A round
/// that stopped offers only its own way on: what the last one before it said may no longer hold.
/// A stop with no way on from here offers nothing (a server without the route, #888: this
/// device's notes would go nowhere).
pub fn memory_asks(m: &MemoryState) -> Vec<MemoryAsk> {
    let ask = |text: String, actions| MemoryAsk { text, actions };
    if let Some(problem) = m.problem {
        let nothing = "Nothing was written here".to_owned();
        return match problem {
            MemoryProblem::Older | MemoryProblem::Gone => {
                vec![ask(nothing, vec![(USE_MINE, MemoryAction::UseMine)])]
            }
            MemoryProblem::OtherVault { replace: true } | MemoryProblem::Unreadable => {
                vec![ask(nothing, vec![(REPLACE, MemoryAction::Replace)])]
            }
            _ => Vec::new(),
        };
    }
    let mut out = Vec::new();
    for held in &m.held {
        let n = held.notes.len();
        let notes = if n == 1 { "1 note".to_owned() } else { format!("{n} notes") };
        let settle = |delete| MemoryAction::SettleHeld { held: held.clone(), delete };
        out.push(ask(
            format!("{notes} of {} deleted here", held.bucket.label),
            vec![("Delete everywhere", settle(true)), ("Restore", settle(false))],
        ));
    }
    for moved in &m.moved {
        out.push(ask(
            format!("{} moved: memory not synced", moved.bucket.label),
            vec![("Sync this folder", MemoryAction::SyncMoved(moved.clone()))],
        ));
    }
    // A picked folder that is not read here (missing, or not readable): its place may be another.
    let picked = |key: &str| matches!(Key::parse(key), Some(Key::Folder(_)));
    for w in m.waits.iter().filter(|w| w.wait == Wait::Folder && picked(&w.key)) {
        out.push(ask(
            format!("{} is not read on this device", w.label),
            vec![
                (RELINK, MemoryAction::Relink(w.key.clone())),
                ("Don't sync here", MemoryAction::StopHere(w.key.clone())),
            ],
        ));
    }
    for key in &m.offered {
        out.push(ask(
            format!("{} syncs on another device", key_label(&Map::new(), key)),
            vec![(SYNC_HERE, MemoryAction::SyncHere(key.clone()))],
        ));
    }
    out
}

/// The moved-folder question (#280): asked once when a round finds a synced bucket's memory in
/// another folder, and again as the confirm of the Sync page's "Sync this folder".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedQuestion {
    pub title: String,
    pub body: String,
    /// The buckets it asks about: key and profile.
    pub buckets: Vec<(String, String)>,
}

/// [`MovedQuestion`] for the buckets of `moved` that were not asked about yet: by the base
/// ([`Moved::asked`]: a start does not ask again) and by this run (`asked`, until the base knows).
/// `None` where nothing is left to ask. The count it tells is the notes already synced, which the
/// folder's own join.
pub fn moved_question(moved: &[Moved], asked: &[(String, String)]) -> Option<MovedQuestion> {
    let slot = |m: &Moved| (m.bucket.key.clone(), m.bucket.profile.clone());
    let new: Vec<&Moved> = moved.iter().filter(|m| !m.asked && !asked.contains(&slot(m))).collect();
    let first = new.first()?;
    // One project moved for two Claude accounts is one project.
    let mut keys: Vec<&str> = new.iter().map(|m| m.bucket.key.as_str()).collect();
    keys.sort();
    keys.dedup();
    let notes: usize = new.iter().map(|m| m.notes).sum();
    let (title, whose) = match keys.len() {
        1 => (format!("{} moved", first.bucket.label), "its"),
        n => (format!("{n} projects moved"), "their"),
    };
    let body = format!(
        "Sync {whose} memory there? This joins the new folder's notes with the {notes} already \
         synced, on every device."
    );
    Some(MovedQuestion { title, body, buckets: new.iter().map(|m| slot(m)).collect() })
}

/// Remove refused: a store of another account here could not forget the entries.
pub const FOREIGN_NOT_REMOVED: &str = "Not removed: another account's sync data here is unreadable";

/// What is wrong with a new passphrase and its confirmation, as the setup dialog says it; the
/// manager checks the same rule again.
pub fn passphrase_problem(passphrase: &str, confirm: &str) -> Option<String> {
    if passphrase.is_empty() {
        return Some("Enter a passphrase.".into());
    }
    match passphrase_error(passphrase) {
        Some(PassphraseError::TooShort) => {
            return Some(format!("Passphrase must be at least {PASSPHRASE_MIN} characters."));
        }
        Some(PassphraseError::TooCommon) => {
            return Some("That passphrase is too easy to guess. Pick something else.".into());
        }
        None => {}
    }
    (passphrase != confirm).then(|| "Passphrases do not match.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::{MemoryBucket, Note, Waiting};
    use crate::report::{AreaFact, Issue, IssueCode};

    fn state(status: Status) -> SyncState {
        SyncState {
            status,
            last_synced_at: None,
            conflicts: vec![],
            unavailable: vec![],
            trusted: false,
            note: None,
            areas: None,
            foreign: Vec::new(),
            memory: None,
            held_back: 0,
        }
    }

    /// #858: the held-back row names the file it waits for.
    #[test]
    fn the_held_back_tip_names_the_origins_file() {
        assert!(HELD_BACK_TIP.contains(crate::origin::FILE));
    }

    /// #888: "Sync Claude memory" cannot be switched without a keystore, signed out, before sync
    /// is set up or while it is locked, and its tooltip says which; it can wherever a round runs.
    #[test]
    fn the_memory_switch_says_why_it_cannot_be_switched() {
        let block = |status, signed_out, keystore| {
            memory_switch_block(&state(status), signed_out, keystore).unwrap_or("")
        };
        assert!(block(Status::Synced, false, false).contains("no OS keystore"));
        assert!(block(Status::Off, false, false).contains("no OS keystore"), "the keystore first");
        assert!(block(Status::Synced, true, true).starts_with("Sign in"));
        assert!(block(Status::Off, false, true).starts_with("Set up Settings Sync"));
        assert!(block(Status::Locked, false, true).starts_with("Unlock Settings Sync"));
        for status in [Status::Synced, Status::Conflict, Status::Offline, Status::Error] {
            assert_eq!(memory_switch_block(&state(status), false, true), None, "{status:?}");
        }
        let unreadable = SyncState { note: Some(Note::StoreUnreadable), ..state(Status::Error) };
        assert!(memory_switch_block(&unreadable, false, true).is_some());
    }

    fn bucket(key: &str, label: &str) -> MemoryBucket {
        MemoryBucket { key: key.into(), profile: "default".into(), label: label.into() }
    }

    /// #888: what the last round left to ask, each with its buttons: deletes held, a folder that
    /// moved, a picked folder that is not here, one another device picked.
    #[test]
    fn the_memory_line_asks_what_the_last_round_left_open() {
        let held = Held { bucket: bucket("ws:a", "App"), notes: vec!["a.md".into(); 4] };
        let moved = Moved { bucket: bucket("ws:d", "Docs"), notes: 30, asked: true };
        let wait =
            |key: &str, label: &str, wait| Waiting { key: key.into(), label: label.into(), wait };
        let m = MemoryState {
            held: vec![held.clone()],
            moved: vec![moved.clone()],
            waits: vec![
                wait("folder:/srv/notes", "notes", Wait::Folder),
                // Not asked about: Claude Code makes that one, and a workspace has its own re-link.
                wait("folder:~/plans", "plans", Wait::Claude),
                wait("ws:s", "Site", Wait::Folder),
            ],
            offered: vec!["folder:~".into(), "folder:~/work/ideas".into()],
            ..MemoryState::default()
        };
        let asks = memory_asks(&m);
        let texts: Vec<&str> = asks.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "4 notes of App deleted here",
                "Docs moved: memory not synced",
                "notes is not read on this device",
                "Home folder syncs on another device",
                "ideas syncs on another device",
            ]
        );
        let labels = |i: usize| asks[i].actions.iter().map(|(l, _)| *l).collect::<Vec<_>>();
        assert_eq!(labels(0), ["Delete everywhere", "Restore"]);
        let settle = |delete| MemoryAction::SettleHeld { held: held.clone(), delete };
        assert_eq!(asks[0].actions[0].1, settle(true));
        assert_eq!(asks[0].actions[1].1, settle(false));
        assert_eq!(asks[1].actions, [("Sync this folder", MemoryAction::SyncMoved(moved))]);
        assert_eq!(labels(2), ["Re-link\u{2026}", "Don't sync here"]);
        assert_eq!(asks[2].actions[0].1, MemoryAction::Relink("folder:/srv/notes".into()));
        assert_eq!(asks[3].actions, [("Sync here", MemoryAction::SyncHere("folder:~".into()))]);
        assert!(memory_asks(&MemoryState::default()).is_empty());
    }

    /// #888: a round that stopped offers its own way on, and none where this device's notes
    /// would go nowhere: a server without the route never gets "Use this device's notes".
    #[test]
    fn a_stopped_memory_round_offers_only_its_own_way_on() {
        let asks = |problem| {
            let held = Held { bucket: bucket("ws:a", "App"), notes: vec!["a.md".into()] };
            let m = MemoryState {
                problem: Some(problem),
                held: vec![held],
                offered: vec!["folder:~".into()],
                ..MemoryState::default()
            };
            let asks = memory_asks(&m);
            asks.into_iter().flat_map(|a| a.actions).collect::<Vec<_>>()
        };
        for older in [MemoryProblem::Older, MemoryProblem::Gone] {
            assert_eq!(asks(older), [("Use this device's notes", MemoryAction::UseMine)]);
        }
        let replace = [("Replace with this device's notes", MemoryAction::Replace)];
        assert_eq!(asks(MemoryProblem::OtherVault { replace: true }), replace);
        assert_eq!(asks(MemoryProblem::Unreadable), replace);
        let none = [
            MemoryProblem::NoRoute,
            MemoryProblem::OtherVault { replace: false },
            MemoryProblem::Offline,
            MemoryProblem::Unauthorized,
            MemoryProblem::EmailUnconfirmed,
            MemoryProblem::PremiumRequired,
            MemoryProblem::TooLarge,
            MemoryProblem::RetryExhausted,
            MemoryProblem::Newer,
            MemoryProblem::NoKeystore,
            MemoryProblem::Internal,
        ];
        for problem in none {
            assert!(asks(problem).is_empty(), "{problem:?}");
        }
    }

    /// #888: the moved-folder question is asked once, for all the buckets that moved, and tells
    /// how many synced notes the new folder's join.
    #[test]
    fn the_moved_question_is_asked_once_and_tells_the_count() {
        let moved = |key: &str, label: &str, notes, asked| Moved {
            bucket: bucket(key, label),
            notes,
            asked,
        };
        let one = [moved("ws:d", "Docs", 30, false)];
        let q = moved_question(&one, &[]).expect("a question");
        assert_eq!(q.title, "Docs moved");
        assert_eq!(
            q.body,
            "Sync its memory there? This joins the new folder's notes with the 30 already \
             synced, on every device."
        );
        assert_eq!(q.buckets, [("ws:d".to_owned(), "default".to_owned())]);
        // Asked before, by the base or in this run: not again.
        assert_eq!(moved_question(&[moved("ws:d", "Docs", 30, true)], &[]), None);
        assert_eq!(moved_question(&one, &q.buckets), None);
        // Several at once are one question, which counts them all.
        let three = [
            moved("ws:d", "Docs", 30, false),
            moved("ws:s", "Site", 2, false),
            moved("ws:x", "Old", 5, true),
            moved("ws:a", "App", 1, false),
        ];
        let q = moved_question(&three, &[]).expect("a question");
        assert_eq!(q.title, "3 projects moved");
        assert!(q.body.starts_with("Sync their memory there?"), "{}", q.body);
        assert!(q.body.contains("the 33 already synced"), "{}", q.body);
        assert_eq!(q.buckets.len(), 3);
    }

    /// #395: a switch per area, Claude logins under Claude accounts; the heading counts what
    /// syncs and follows a switch.
    #[test]
    fn each_area_has_a_switch_and_the_heading_counts_what_syncs() {
        let label = |off: &[Area]| areas_on_label(&Area::ALL, off);
        let all = area_switches(&Area::ALL, &[]);
        assert_eq!(all.iter().map(|s| s.area).collect::<Vec<_>>(), Area::ALL);
        assert!(all.iter().all(|s| s.on));
        let under: Vec<_> = all.iter().filter_map(|s| Some((s.area, s.under?))).collect();
        assert_eq!(under, [(Area::ClaudeSessions, true)]);
        assert_eq!(label(&[]), "All");
        // A new device: everything but theme files (#943), which wait to be switched on.
        assert_eq!(label(&report::off_areas(&serde_json::Map::new())), "7 of 8");
        let config = report::set_off(&serde_json::Map::new(), Area::Favorites, true);
        assert_eq!(label(&report::off_areas(&config)), "6 of 8");
        let config = report::set_off(&config, Area::SshGroups, true);
        assert_eq!(label(&report::off_areas(&config)), "5 of 8");
        let config = report::set_off(&config, Area::Favorites, false);
        assert_eq!(label(&report::off_areas(&config)), "6 of 8");
        let config = report::set_off(&config, Area::Themes, false);
        assert_eq!(label(&report::off_areas(&config)), "7 of 8");
        // Accounts off: the logins' row greys out, and their own switch no longer counts.
        let logins = |off: &[Area]| area_switches(&Area::ALL, off)[Area::ClaudeSessions as usize];
        assert!(logins(&[Area::ClaudeAccounts]).on);
        assert_eq!(logins(&[Area::ClaudeAccounts]).under, Some(false));
        assert_eq!(label(&[Area::ClaudeAccounts]), "6 of 8");
        assert_eq!(label(&[Area::ClaudeAccounts, Area::ClaudeSessions]), "6 of 8");
        assert_eq!(label(&Area::ALL), "0 of 8");
        // Who never had a favorite sees no switch for them, and counts none.
        let new = serde_json::Map::new();
        let (shown, off) = (report::shown_areas(&new), report::off_areas(&new));
        assert!(area_switches(&shown, &off).iter().all(|s| s.area != Area::Favorites));
        assert_eq!(areas_on_label(&shown, &off), "6 of 7");
    }

    #[test]
    fn each_flow_has_its_lines_and_its_fallback() {
        let setup = |e| setup_error_text(Flow::Setup, e);
        let reset = |e| setup_error_text(Flow::Reset, e);
        assert_eq!(
            setup(SetupError::VaultExists),
            "This account already has sync set up. Use Unlock instead"
        );
        assert_eq!(reset(SetupError::BadCredentials), "That account password is not correct");
        assert_eq!(
            reset(SetupError::PassphraseIsPassword),
            "Pick a passphrase other than your account password"
        );
        assert_eq!(
            setup(SetupError::Passphrase(PassphraseError::TooShort)),
            "Passphrase must be at least 10 characters"
        );
        // Another flow's code, or one without a line: the generic line.
        assert_eq!(setup(SetupError::BadCredentials), "Could not set up sync");
        assert_eq!(reset(SetupError::AlreadySetup), "Could not reset sync");
        assert_eq!(setup(SetupError::AccountChanged), "Could not set up sync");
        assert_eq!(reset(SetupError::EmailUnconfirmed), "Confirm your address first");
        for told in [setup(SetupError::PremiumRequired), reset(SetupError::PremiumRequired)] {
            assert_eq!(told, "Settings Sync is part of Premium. Redeem a code to use it.");
        }
    }

    #[test]
    fn the_status_line_follows_the_state() {
        let when = |_| "just now".to_string();
        assert_eq!(status_label(&state(Status::Synced), true, when), "Not signed in");
        assert_eq!(status_label(&state(Status::Off), false, when), "Sync off");
        let synced = SyncState { last_synced_at: Some(5), ..state(Status::Synced) };
        assert_eq!(status_label(&synced, false, when), "Synced \u{b7} just now");
        let failed = SyncState { note: Some(Note::Unauthorized), ..state(Status::Error) };
        assert_eq!(status_label(&failed, false, when), "Sign in again");
        assert_eq!(
            status_tip(&failed, false).as_deref(),
            Some("Your sign-in expired; sign in again.")
        );
        let unconfirmed = SyncState { note: Some(Note::EmailUnconfirmed), ..state(Status::Error) };
        assert_eq!(status_label(&unconfirmed, false, when), "Confirm your address first");
        let ended = SyncState { note: Some(Note::PremiumRequired), ..state(Status::Error) };
        assert_eq!(status_label(&ended, false, when), "Needs Premium");
        let tip = status_tip(&ended, false).expect("a reason");
        assert_eq!(tip, "It is part of Premium; what changes here stays on this device.");
    }

    /// A device locked by a reset on another one says so and which passphrase opens it now.
    #[test]
    fn a_reset_on_another_device_is_said_where_unlock_is() {
        let reset = SyncState::of(Status::Locked);
        let reset = SyncState { note: Some(Note::VaultReset), ..reset };
        assert_eq!(status_label(&reset, false, |_| String::new()), "Sync was reset: unlock again");
        let tip = status_tip(&reset, false).expect("a reason");
        assert!(tip.starts_with("Unlock with the new passphrase."), "{tip}");
        assert_eq!(status_level(&reset, false), Level::Warn);
        assert_eq!(status_tip(&state(Status::Locked), false), None);
    }

    /// #1038: a failed sync is a few words with a red mark, its reason in the tooltip.
    #[test]
    fn a_failed_sync_is_short_with_its_reason_in_the_tip() {
        let newer = SyncState { note: Some(Note::BadPayload), ..state(Status::Error) };
        assert_eq!(status_label(&newer, false, |_| String::new()), "Needs a newer version");
        assert_eq!(status_level(&newer, false), Level::Error);
        let tip = status_tip(&newer, false).expect("a reason");
        assert!(tip.contains("update Trunkr on this device"), "{tip}");
        assert!(!tip.contains("all your devices"), "{tip}");
        for note in Note::ALL {
            let s = SyncState { note: Some(note), ..state(Status::Error) };
            let line = status_label(&s, false, |_| String::new());
            assert!(line.chars().count() <= 26, "{note:?}: {line}");
            assert!(!line.contains(':') && !line.contains(';'), "{note:?}: {line}");
        }
        assert_eq!(status_tip(&state(Status::Synced), false), None);
        assert_eq!(status_level(&state(Status::Offline), false), Level::Warn);
        assert_eq!(status_level(&state(Status::Error), true), Level::Idle);
    }

    #[test]
    fn each_state_offers_its_buttons() {
        let off = section(&state(Status::Off), false, false);
        assert!(off.setup && off.unlock && !off.disable && off.now.is_none() && !off.details);
        assert!(!off.reset);
        // A wrong secret on a fresh device: the reset link comes up.
        assert!(section(&state(Status::Off), false, true).reset);
        let locked = section(&state(Status::Locked), false, false);
        assert!(!locked.setup && locked.unlock && locked.disable && locked.reset);
        let synced = section(&state(Status::Synced), false, true);
        assert_eq!(synced.now, Some("Sync now"));
        assert!(synced.trust && !synced.reset && !synced.unlock);
        let offline = section(&state(Status::Offline), false, false);
        assert_eq!(offline.now, Some("Try again"));
        assert!(!offline.trust);
        let out = section(&state(Status::Synced), true, false);
        assert!(out.sign_in && !out.setup && out.now.is_none() && !out.disable);
    }

    #[test]
    fn an_unreadable_store_says_restart_and_offers_only_disable() {
        let s = SyncState { note: Some(Note::StoreUnreadable), ..state(Status::Error) };
        let offered = section(&s, false, false);
        assert!(offered.disable && offered.now.is_none() && !offered.trust);
        assert!(!offered.unlock && !offered.setup && !offered.reset);
        assert_eq!(status_label(&s, false, |_| String::new()), "Can't read sync data");
        assert_eq!(
            status_tip(&s, false).as_deref(),
            Some(
                "This device's sync data cannot be read; if a restart does not help, disable \
                 sync here."
            )
        );
    }

    #[test]
    fn only_per_area_trouble_is_counted() {
        // A whole-sync failure: every row red, but nothing counted on the toggle.
        let failed = section(&state(Status::Error), false, false);
        assert_eq!(failed.trouble, 0);
        assert!(failed.any_trouble);
        let mut areas: crate::report::AreaFacts = Default::default();
        areas[0] = AreaFact {
            count: 1,
            issues: vec![Issue { code: IssueCode::NoKeystore, label: None, kept: None }],
            ..AreaFact::default()
        };
        let one = section(&SyncState { areas: Some(areas), ..state(Status::Synced) }, false, false);
        assert_eq!(one.trouble, 1);
        assert_eq!(
            details_toggle_label(false, one.trouble),
            "Show what synced (1 needs attention)"
        );
        assert_eq!(details_toggle_label(false, 3), "Show what synced (3 need attention)");
        assert_eq!(details_toggle_label(true, 3), "Hide details");
    }

    #[test]
    fn the_foreign_entries_are_counted_in_words() {
        assert_eq!(foreign_label(1), "1 entry came from another account");
        assert_eq!(foreign_label(3), "3 entries came from another account");
    }

    #[test]
    fn a_new_passphrase_is_checked_before_it_is_compared() {
        assert_eq!(passphrase_problem("", "").as_deref(), Some("Enter a passphrase."));
        assert!(passphrase_problem("short", "short").unwrap().contains("at least 10"));
        assert!(passphrase_problem("password123", "password123").is_some());
        assert_eq!(
            passphrase_problem("a long passphrase", "a long passphrase!").as_deref(),
            Some("Passphrases do not match.")
        );
        assert_eq!(passphrase_problem("a long passphrase", "a long passphrase"), None);
    }
}
