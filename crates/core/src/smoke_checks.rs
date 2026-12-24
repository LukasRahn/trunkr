//! The smoke-test list (#400, flag `SMOKE_CHECKS`): the checks no test of theirs covers that the
//! panes' agents end their work with, each with where it runs ([`Runs`], #1011), collected in one
//! place instead of scattered over panes. An agent adds one through its tools (`add_smoke_check`, [`check_arg`]); the user marks
//! it **Works** or **Doesn't work**, and a note on the second goes back to the agent's pane
//! ([`failed_prompt`]): queued while it works, typed into its prompt for the user to send.
//!
//! UI-free: the list, its rules, and its file's JSON. Stored on this device in the data folder
//! ([`FILE`]), never in the config, so it does not sync. The pane a check came from is known for
//! this run only (ids only grow within a run): after a restart an id names another pane, so it
//! is never written.

use serde_json::{Map, Value, json};

use crate::agent_tools::invisible;
use crate::layout::PaneId;

/// The list's file in the data folder.
pub const FILE: &str = "smoke-checks.json";

/// The longest check, in characters: one short line, as a smoke test is.
pub const MAX_TEXT: usize = 300;
/// The longest note on a failed check, in characters.
pub const MAX_NOTE: usize = 1000;
/// The most checks the list keeps: past it, the oldest done ones go; with only open ones left, a
/// new one is refused.
pub const MAX_CHECKS: usize = 200;

/// Where a check stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Works,
    Fails,
}

impl State {
    fn id(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Works => "works",
            State::Fails => "fails",
        }
    }

    fn from_id(id: &str) -> Option<State> {
        [State::Open, State::Works, State::Fails].into_iter().find(|s| s.id() == id)
    }
}

/// Where a check is run (#1011): on the CI runners, on the user's own computer by an agent, or
/// by the user's own hands and eyes. A batch smoke run drives each where it belongs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Runs {
    /// In a CI job .
    Runner,
    /// On the user's own computer, driven by an agent without the user.
    Pc,
    /// By the user: feel, look, what nothing else can check. `where` is optional (the user,
    /// #1011): an agent that leaves it out, and every check saved before, reads as this.
    #[default]
    User,
}

impl Runs {
    /// Every place, in the order the tool lists them.
    pub const ALL: [Runs; 3] = [Runs::Runner, Runs::Pc, Runs::User];

    /// The word in the tool's argument and in the file.
    pub fn id(self) -> &'static str {
        match self {
            Runs::Runner => "runner",
            Runs::Pc => "pc",
            Runs::User => "user",
        }
    }

    pub fn from_id(id: &str) -> Option<Runs> {
        Runs::ALL.into_iter().find(|r| r.id() == id)
    }

    /// What the list shows for it.
    pub fn label(self) -> &'static str {
        match self {
            Runs::Runner => "Runner",
            Runs::Pc => "On the PC",
            Runs::User => "By hand",
        }
    }
}

/// One check, and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Unique in the list, never reused while it holds a check.
    pub id: u64,
    pub text: String,
    /// Where it is run.
    pub runs: Runs,
    /// The pane's name when the check came in, its workspace (`None`: a plain tab) and branch.
    pub pane_name: String,
    pub workspace: Option<String>,
    pub branch: Option<String>,
    /// The pane in this run, for a failed check's note; `None` once the app restarted.
    pub pane: Option<PaneId>,
    pub state: State,
    /// What the user wrote when it did not work.
    pub note: Option<String>,
    /// When it came in, ms since the epoch.
    pub at: u64,
}

impl Check {
    /// Where it came from, in one line: `pane · workspace · branch`, the missing ones left out.
    pub fn origin(&self) -> String {
        let parts =
            [Some(self.pane_name.as_str()), self.workspace.as_deref(), self.branch.as_deref()];
        parts.into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
    }

    /// The list's line under the check: where it runs, then where it came from.
    pub fn detail(&self) -> String {
        let origin = self.origin();
        match origin.is_empty() {
            true => self.runs.label().to_owned(),
            false => format!("{} \u{b7} {origin}", self.runs.label()),
        }
    }

    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("id".into(), self.id.into());
        o.insert("text".into(), self.text.clone().into());
        o.insert("runs".into(), self.runs.id().into());
        o.insert("pane".into(), self.pane_name.clone().into());
        if let Some(w) = &self.workspace {
            o.insert("workspace".into(), w.clone().into());
        }
        if let Some(b) = &self.branch {
            o.insert("branch".into(), b.clone().into());
        }
        o.insert("state".into(), self.state.id().into());
        if let Some(n) = &self.note {
            o.insert("note".into(), n.clone().into());
        }
        o.insert("at".into(), self.at.into());
        Value::Object(o)
    }

    /// A check as the file has it; `None` for one this build cannot read, which is skipped.
    fn from_json(v: &Value) -> Option<Check> {
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        let check = Check {
            id: v.get("id")?.as_u64()?,
            text: one_line(&text("text")?, MAX_TEXT)?,
            // A check saved before #1011, or with a place this build does not know: the user's.
            runs: v.get("runs").and_then(Value::as_str).and_then(Runs::from_id).unwrap_or_default(),
            pane_name: text("pane").unwrap_or_default(),
            workspace: text("workspace").filter(|w| !w.is_empty()),
            branch: text("branch").filter(|b| !b.is_empty()),
            pane: None,
            state: State::from_id(v.get("state")?.as_str()?)?,
            note: text("note").filter(|n| !n.is_empty()),
            at: v.get("at").and_then(Value::as_u64).unwrap_or(0),
        };
        Some(check)
    }
}

/// Where a new check came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    /// Where the check is run, as the agent said ([`runs_arg`]).
    pub runs: Runs,
    pub pane: Option<PaneId>,
    pub pane_name: String,
    pub workspace: Option<String>,
    pub branch: Option<String>,
}

/// What [`Checks::add`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    New(u64),
    /// The same check from the same pane is open already.
    Already(u64),
}

/// The list, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    list: Vec<Check>,
}

impl Checks {
    /// The list a file holds. A file that is no list reads as empty: the caller keeps it aside
    /// before anything is saved over it ([`Checks::parse`] says which).
    pub fn parse(text: &str) -> Result<Checks, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let items = v.get("checks").and_then(Value::as_array).ok_or("no list of checks")?;
        let mut list: Vec<Check> = items.iter().filter_map(Check::from_json).collect();
        // Ids are the list's key: a file edited by hand with a repeat keeps the first.
        let mut seen = std::collections::HashSet::new();
        list.retain(|c| seen.insert(c.id));
        list.sort_by(|a, b| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
        list.truncate(MAX_CHECKS);
        Ok(Checks { list })
    }

    /// The file's text.
    pub fn to_text(&self) -> String {
        let checks: Vec<Value> = self.list.iter().map(Check::to_json).collect();
        let mut text = serde_json::to_string_pretty(&json!({"version": 1, "checks": checks}))
            .unwrap_or_default();
        text.push('\n');
        text
    }

    pub fn list(&self) -> &[Check] {
        &self.list
    }

    /// The list as `manifold.smokeChecks()` gives it (#1072), newest first: each check's `id`,
    /// `text`, the line under it (`detail`), `state` (`open`, `works`, `fails`) and `note`.
    pub fn to_mods(&self) -> Value {
        let one = |c: &Check| {
            json!({ "id": c.id, "text": c.text, "detail": c.detail(), "state": c.state.id(),
                "note": c.note })
        };
        Value::Array(self.list.iter().map(one).collect())
    }

    pub fn get(&self, id: u64) -> Option<&Check> {
        self.list.iter().find(|c| c.id == id)
    }

    /// How many still wait for the user.
    pub fn open_count(&self) -> usize {
        self.list.iter().filter(|c| c.state == State::Open).count()
    }

    /// Adds `text` (checked by [`check_arg`]) from `origin` at `now`, on top. The same text from
    /// the same pane while it is still open is not added twice: an agent that repeats its list
    /// at the end of each turn adds nothing new.
    pub fn add(&mut self, text: &str, origin: Origin, now: u64) -> Result<Added, String> {
        let same = |c: &&Check| {
            c.state == State::Open && c.text == text && c.pane.is_some() && c.pane == origin.pane
        };
        if let Some(c) = self.list.iter_mut().find(|c| same(&&**c)) {
            // The agent's latest word on where it runs counts.
            c.runs = origin.runs;
            return Ok(Added::Already(c.id));
        }
        if self.list.len() >= MAX_CHECKS {
            // The oldest done one makes room; open ones are the user's to clear.
            let Some(at) = self.list.iter().rposition(|c| c.state != State::Open) else {
                return Err(FULL.into());
            };
            self.list.remove(at);
        }
        let id = self.list.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let Origin { runs, pane, pane_name, workspace, branch } = origin;
        let check = Check {
            id,
            text: text.to_owned(),
            runs,
            pane_name,
            workspace: workspace.filter(|w| !w.is_empty()),
            branch: branch.filter(|b| !b.is_empty()),
            pane,
            state: State::Open,
            note: None,
            at: now,
        };
        self.list.insert(0, check);
        Ok(Added::New(id))
    }

    /// Check `id` works. `false`: there is no such check.
    pub fn works(&mut self, id: u64) -> bool {
        self.set(id, State::Works, None)
    }

    /// Check `id` does not work, with the user's `note` (checked by [`note_arg`]).
    pub fn fails(&mut self, id: u64, note: &str) -> bool {
        self.set(id, State::Fails, Some(note.to_owned()))
    }

    /// Check `id` back to open, its note gone.
    pub fn reopen(&mut self, id: u64) -> bool {
        self.set(id, State::Open, None)
    }

    fn set(&mut self, id: u64, state: State, note: Option<String>) -> bool {
        let Some(c) = self.list.iter_mut().find(|c| c.id == id) else { return false };
        c.state = state;
        c.note = note;
        true
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|c| c.id != id);
        self.list.len() != before
    }

    /// Every check that is done goes; the open ones stay.
    pub fn clear_done(&mut self) -> usize {
        let before = self.list.len();
        self.list.retain(|c| c.state == State::Open);
        before - self.list.len()
    }
}

/// What a check is refused with while the list holds only open ones.
pub const FULL: &str = "The user's smoke-test list is full.";

/// `text` as one line: whitespace runs (newlines too) become one blank, invisible characters
/// go, and it is trimmed. `None` when nothing is left or it is longer than `max` characters.
fn one_line(text: &str, max: usize) -> Option<String> {
    let kept: String = text.chars().filter(|&c| !invisible(c)).collect();
    let line = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty() && line.chars().count() <= max && !line.chars().any(char::is_control))
        .then_some(line)
}

/// `add_smoke_check`'s argument: the check, as one line.
pub fn check_arg(args: &Value) -> Result<String, String> {
    let Some(text) = args.get("check").and_then(Value::as_str) else {
        return Err("Give the check as \"check\".".into());
    };
    one_line(text, MAX_TEXT).ok_or_else(|| {
        if text.trim().is_empty() {
            "The check is empty.".into()
        } else {
            format!("Keep the check to one line of at most {MAX_TEXT} characters.")
        }
    })
}

/// `add_smoke_check`'s `where`: one of [`Runs::ALL`]'s ids; left out, the user's.
pub fn runs_arg(args: &Value) -> Result<Runs, String> {
    match args.get("where") {
        None | Some(Value::Null) => Ok(Runs::default()),
        Some(v) => v.as_str().and_then(Runs::from_id).ok_or_else(|| {
            let ids: Vec<_> = Runs::ALL.iter().map(|r| format!("\"{}\"", r.id())).collect();
            format!("Give \"where\" as one of {}.", ids.join(", "))
        }),
    }
}

/// The note the user writes on a failed check: required, at most [`MAX_NOTE`] characters.
pub fn note_arg(note: &str) -> Result<String, String> {
    let kept: String = note.chars().filter(|&c| !invisible(c)).collect();
    let note = kept.trim();
    if note.is_empty() {
        return Err("Say what went wrong".into());
    }
    if note.chars().count() > MAX_NOTE {
        return Err(format!("At most {MAX_NOTE} characters"));
    }
    Ok(note.to_owned())
}

/// What a failed check sends to its agent's pane: one prompt with the check and the user's note.
pub fn failed_prompt(check: &str, note: &str) -> String {
    format!(
        "The user's smoke test failed. Check: {check}\nWhat they saw: {note}\nFind the cause and \
         fix it; then add the check to the smoke-test list again."
    )
}

/// The title bar tool's tip: the open checks counted.
pub fn menu_label(open: usize) -> String {
    match open {
        0 => "Smoke tests".into(),
        n => format!("Smoke tests \u{b7} {n} open"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(pane: PaneId) -> Origin {
        Origin {
            runs: Runs::Pc,
            pane: Some(pane),
            pane_name: "ui".into(),
            workspace: Some("client".into()),
            branch: Some("feat/panel".into()),
        }
    }

    #[test]
    fn a_check_is_one_short_visible_line() {
        assert_eq!(check_arg(&json!({"check": "  Open\n Settings  "})), Ok("Open Settings".into()));
        assert_eq!(check_arg(&json!({"check": "a\u{202E}b"})), Ok("ab".into()));
        // Tag characters and variation selectors can carry a hidden text.
        let hidden = "a\u{E0041}\u{E007F}\u{FE01}\u{E0100}b";
        assert_eq!(check_arg(&json!({ "check": hidden })), Ok("ab".into()));
        assert!(check_arg(&json!({"check": " \n "})).is_err());
        assert!(check_arg(&json!({})).is_err());
        assert!(check_arg(&json!({"check": 3})).is_err());
        assert!(check_arg(&json!({"check": "x".repeat(MAX_TEXT + 1)})).is_err());
        assert!(check_arg(&json!({"check": "x".repeat(MAX_TEXT)})).is_ok());
        assert!(check_arg(&json!({"check": "a\u{7}b"})).is_err(), "a bell is no text");
    }

    #[test]
    fn a_note_is_required_and_bounded() {
        assert_eq!(note_arg("  the row wraps \n"), Ok("the row wraps".into()));
        assert!(note_arg(" \u{200B} ").is_err());
        assert!(note_arg(&"x".repeat(MAX_NOTE + 1)).is_err());
    }

    #[test]
    fn checks_come_in_newest_first_and_a_repeat_from_the_same_pane_is_not_added() {
        let mut c = Checks::default();
        assert_eq!(c.add("one", origin(1), 10), Ok(Added::New(1)));
        assert_eq!(c.add("two", origin(1), 20), Ok(Added::New(2)));
        assert_eq!(c.add("one", origin(1), 30), Ok(Added::Already(1)));
        assert_eq!(c.add("one", origin(2), 30), Ok(Added::New(3)), "another pane's is its own");
        let texts: Vec<_> = c.list().iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "one"]);
        assert_eq!(c.open_count(), 3);
        // Once done, the same check comes in again as a new one: the agent fixed something.
        assert!(c.works(1));
        assert_eq!(c.add("one", origin(1), 40), Ok(Added::New(4)));
    }

    #[test]
    fn works_fails_reopen_remove_and_clear_done() {
        let mut c = Checks::default();
        c.add("a", origin(1), 1).unwrap();
        c.add("b", origin(1), 2).unwrap();
        c.add("c", origin(1), 3).unwrap();
        assert!(c.works(1));
        assert!(c.fails(2, "wraps"));
        assert_eq!(c.get(2).unwrap().note.as_deref(), Some("wraps"));
        assert_eq!(c.open_count(), 1);
        assert!(c.reopen(2));
        assert_eq!(c.get(2).unwrap().note, None);
        assert!(!c.works(99));
        assert_eq!(c.clear_done(), 1);
        assert!(c.remove(3));
        assert!(!c.remove(3));
        assert_eq!(c.list().iter().map(|c| c.id).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn a_full_list_drops_the_oldest_done_check_and_refuses_with_only_open_ones() {
        let mut c = Checks::default();
        for i in 0..MAX_CHECKS {
            c.add(&format!("c{i}"), origin(1), i as u64).unwrap();
        }
        assert_eq!(c.add("more", origin(1), 1000), Err(FULL.into()));
        c.works(1);
        c.works(5);
        assert!(matches!(c.add("more", origin(1), 1000), Ok(Added::New(_))));
        assert!(c.get(1).is_none(), "the oldest done one went");
        assert!(c.get(5).is_some());
        assert_eq!(c.list().len(), MAX_CHECKS);
    }

    #[test]
    fn the_file_keeps_everything_but_the_pane_of_this_run() {
        let mut c = Checks::default();
        c.add("a", origin(7), 1).unwrap();
        c.add("b", Origin { pane: Some(8), pane_name: "x".into(), ..Origin::default() }, 2)
            .unwrap();
        c.fails(1, "no");
        let back = Checks::parse(&c.to_text()).unwrap();
        assert_eq!(back.list().len(), 2);
        let a = back.get(1).unwrap();
        assert_eq!((a.state, a.note.as_deref(), a.pane), (State::Fails, Some("no"), None));
        assert_eq!(a.origin(), "ui \u{b7} client \u{b7} feat/panel");
        assert_eq!(a.runs, Runs::Pc);
        assert_eq!(back.get(2).unwrap().runs, Runs::User);
        assert_eq!(back.get(2).unwrap().origin(), "x");
        assert!(!c.to_text().contains("\"pane\": 7"));
    }

    #[test]
    fn a_broken_file_is_an_error_and_a_bad_entry_is_skipped() {
        assert!(Checks::parse("not json").is_err());
        assert!(Checks::parse("[]").is_err());
        let text = r#"{"checks": [
            {"id": 1, "text": "ok", "state": "open", "at": 5},
            {"id": 1, "text": "repeat id", "state": "open", "at": 4},
            {"id": 2, "text": "", "state": "open"},
            {"id": 3, "text": "odd state", "state": "maybe"},
            {"text": "no id", "state": "open"}
        ]}"#;
        let c = Checks::parse(text).unwrap();
        assert_eq!(c.list().iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["ok"]);
    }

    /// #1011: WHEN an agent adds a smoke check THEN it says where the check runs, and the list
    /// shows it.
    #[test]
    fn a_check_says_where_it_runs() {
        assert_eq!(runs_arg(&json!({"check": "x", "where": "runner"})), Ok(Runs::Runner));
        assert_eq!(runs_arg(&json!({"check": "x", "where": "pc"})), Ok(Runs::Pc));
        assert_eq!(runs_arg(&json!({"check": "x", "where": "user"})), Ok(Runs::User));
        assert_eq!(runs_arg(&json!({"check": "x"})), Ok(Runs::User), "left out: the user's");
        assert!(runs_arg(&json!({"check": "x", "where": "cloud"})).is_err());
        assert!(runs_arg(&json!({"check": "x", "where": 1})).is_err());
        let mut c = Checks::default();
        c.add("Restart & update", origin(1), 1).unwrap();
        let o = Origin { runs: Runs::Runner, pane_name: "ci".into(), ..Origin::default() };
        c.add("Pictures in the run", o, 2).unwrap();
        c.add("Feels right", Origin::default(), 3).unwrap();
        let details: Vec<_> = c.list().iter().map(Check::detail).collect();
        assert_eq!(
            details,
            ["By hand", "Runner \u{b7} ci", "On the PC \u{b7} ui \u{b7} client \u{b7} feat/panel"]
        );
        // The file keeps it; one saved before has none and is the user's.
        let back = Checks::parse(&c.to_text()).unwrap();
        assert_eq!(
            back.list().iter().map(|c| c.runs).collect::<Vec<_>>(),
            [Runs::User, Runs::Runner, Runs::Pc]
        );
        let old = r#"{"checks": [{"id": 1, "text": "ok", "state": "open", "at": 5}]}"#;
        assert_eq!(Checks::parse(old).unwrap().list()[0].runs, Runs::User);
    }

    /// The same check again with another place moves it there, and stays one check.
    #[test]
    fn a_check_added_again_takes_the_new_place() {
        let mut c = Checks::default();
        let Ok(Added::New(id)) = c.add("Pictures", origin(1), 1) else { panic!("not added") };
        let again = Origin { runs: Runs::Runner, ..origin(1) };
        assert_eq!(c.add("Pictures", again, 2), Ok(Added::Already(id)));
        assert_eq!(c.list().len(), 1);
        assert_eq!(c.list()[0].runs, Runs::Runner);
    }

    #[test]
    fn the_prompt_and_the_menu_say_it_short() {
        let p = failed_prompt("Open Settings", "it crashed");
        assert!(p.contains("Open Settings") && p.contains("it crashed"));
        assert_eq!(menu_label(0), "Smoke tests");
        assert_eq!(menu_label(3), "Smoke tests \u{b7} 3 open");
    }
}
