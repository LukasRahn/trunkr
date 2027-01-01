//! The start's side of going on after a restart (`trunkr_pulse::come_back`): what the last run wrote
//! down of the agents at work is read before a pane starts, and with their own records it says what
//! becomes of each. This run's note takes its place before anybody is told anything, so an app that
//! ends at every start is seen to. The workspace does the rest (`workspace::come_back`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use trunkr_config::atomic::write_atomic;
use trunkr_config::repair::Config;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, pane_of};
use trunkr_core::session::Conversation;
use trunkr_pulse::accounts::accounts_of;
use trunkr_pulse::agent_session::resume_sessions_on;
use trunkr_pulse::come_back::note::{FILE, LARGEST, Note};
use trunkr_pulse::come_back::record::{Asked, Homes, Record};
use trunkr_pulse::come_back::{At, Ended, Entry, Fate, GoOn, Why, fate, twice};
use trunkr_pulse::{Agent, codex};

/// An agent that was at work when the last run ended.
#[derive(Clone, Debug)]
pub struct Back {
    pub entry: Entry,
    pub fate: Fate,
    /// What ended it, and when.
    pub ended: Ended,
    /// What it waited for the user with, where its record says.
    pub asked: Option<Asked>,
}

/// What a start finds of the run before it, and where this one writes its own note.
#[derive(Debug)]
pub struct CameBack {
    pub file: PathBuf,
    pub note: Note,
    pub who: HashMap<PaneId, Back>,
}

impl CameBack {
    /// For the run that owns the data folder `dir`. What that run left is weighed under `config`.
    /// `cut`: the panes whose agent ran on and had to end now.
    pub fn begin(dir: &Path, config: &Config, cut: &HashSet<PaneId>) -> CameBack {
        let boot = epoch_now_ms().saturating_sub(crate::holders::since_boot().as_millis() as u64);
        let settings = config.get("settings");
        // Without their conversations nobody goes on, or has a question.
        let go_on = resume_sessions_on(settings).then(|| GoOn::of(settings));
        Self::at(dir, &homes(config), go_on, boot, epoch_now_ms(), cut)
    }

    fn at(
        dir: &Path,
        homes: &Homes,
        go_on: Option<GoOn>,
        boot: u64,
        now: u64,
        cut: &HashSet<PaneId>,
    ) -> CameBack {
        let file = dir.join(FILE);
        let (mut hard, mut who) = (Vec::new(), HashMap::new());
        if let Some(mut last) = read(&file) {
            for entry in &mut last.agents {
                entry.kept &= !pane_of(&entry.pane).is_some_and(|pane| cut.contains(&pane));
            }
            let look = |entry: &Entry| homes.look(&entry.thread, entry.since);
            let looks: Vec<(Record, u64)> = last.agents.iter().map(look).collect();
            // A terminal's agent can have lived longer than the app, but not than the computer.
            let cut = last.end.is_none() && boot > last.written;
            let own = last.agents.iter().zip(&looks).filter(|(entry, _)| cut || !entry.kept);
            let alive = own.map(|(_, (_, seen))| *seen).max().unwrap_or_default().min(now);
            let ended = Ended::of(last.end, last.written, boot, alive);
            hard = last.hard;
            let twice = twice(ended, &hard);
            if ended.how.hard() {
                hard.push(now);
            }
            for (entry, (record, seen)) in last.agents.into_iter().zip(looks) {
                let Some(pane) = pane_of(&entry.pane) else { continue };
                let own = if entry.kept { ended.of_kept(boot, seen.min(now)) } else { ended };
                let fate = go_on.map(|go_on| fate(&entry, ended, own, record, go_on, twice));
                let fate = fate.unwrap_or(Fate::Idle);
                let asks = fate == Fate::Asked;
                let asked = asks.then(|| homes.asked(&entry.thread)).flatten();
                who.insert(pane, Back { entry, fate, ended: own, asked });
            }
        }
        // Who is still to go on stands in it until that is done.
        let mut note = Note::begins(now, hard);
        note.agents = who.values().filter(|back| back.fate != Fate::Idle).map(noted).collect();
        note.agents.sort_by(|a, b| a.pane.cmp(&b.pane));
        if let Err(e) = write_atomic(&file, note.to_json().as_bytes()) {
            log::error!("who is at work is not written down: {e}");
        }
        CameBack { file, note, who }
    }

    /// The conversations the agents at work were in, over those the session knows: that is written
    /// a few seconds later.
    pub fn told_of(&self, sessions: &mut HashMap<PaneId, Conversation>) {
        for (pane, back) in &self.who {
            let thread = &back.entry.thread;
            sessions.insert(*pane, (thread.agent.name().to_owned(), thread.id.clone()));
        }
    }

    /// The panes whose agents go on by themselves. One that never got its message goes out with it
    /// in a chat alone: a terminal does not have it any more.
    pub fn going_on(&self) -> HashSet<PaneId> {
        let goes = self.who.iter().filter(|(_, back)| back.fate == Fate::GoesOn);
        goes.map(|(pane, _)| *pane).collect()
    }
}

/// `back` as this run writes it down.
fn noted(back: &Back) -> Entry {
    let waits = match back.fate {
        Fate::Waits(why) => Some(why),
        Fate::Asked => back.entry.waits.filter(|why| *why == Why::Asked),
        Fate::GoesOn | Fate::Unread | Fate::Idle => None,
    };
    let at = if back.fate == Fate::Asked { At::Asks } else { back.entry.at };
    Entry { at, waits, ..back.entry.clone() }
}

fn read(file: &Path) -> Option<Note> {
    if fs::metadata(file).ok()?.len() > LARGEST {
        return None;
    }
    let note = Note::read(&fs::read_to_string(file).ok()?);
    if note.is_none() {
        log::warn!("what the last run wrote of its agents does not read");
    }
    note
}

/// Where the agents under each account in `config` keep their conversations.
fn homes(config: &Config) -> Homes {
    let system = crate::agents::system_homes().codex;
    let trunkr = trunkr_config::paths::trunkr_home();
    let own = accounts_of(config, Agent::Codex.name());
    let own = own.iter().filter_map(|a| codex::home_of(Some(a), trunkr.as_deref()?, &system));
    let codex = std::iter::once(system.clone()).chain(own).collect();
    let claude = crate::pulse::claude_dirs(config);
    let claude = claude.map(|(main, more)| std::iter::once(main).chain(more).collect());
    Homes { claude: claude.unwrap_or_default(), codex }
}

#[cfg(test)]
mod tests {
    use trunkr_pulse::agent_session::Thread;
    use trunkr_pulse::come_back::{How, Way};

    use super::*;

    const MIN: u64 = 60_000;
    const NOW: u64 = 10_000 * MIN;

    /// By its true path: macOS' temp folder lies behind a link.
    fn folder() -> tempfile::TempDir {
        let temp = std::env::temp_dir();
        let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
        tempfile::tempdir_in(temp).unwrap()
    }

    fn sid(n: usize) -> String {
        format!("7c1e5a3b-2d4f-4a6e-9b8c-{n:012}")
    }

    fn entry(n: usize, at: At) -> Entry {
        Entry {
            pane: format!("pane-{n}"),
            thread: Thread::new(Agent::Claude, &sid(n)).unwrap(),
            at,
            since: NOW - 60 * MIN,
            agents: 0,
            commands: 0,
            kept: false,
            waits: None,
        }
    }

    fn left(dir: &Path, end: Option<(Way, u64)>, written: u64, hard: Vec<u64>, agents: &[Entry]) {
        let agents = agents.to_vec();
        let note = Note { began: written, written, end, hard, agents };
        fs::write(dir.join(FILE), note.to_json()).unwrap();
    }

    fn start(dir: &Path, now: u64) -> CameBack {
        let homes = Homes { claude: vec![dir.join("claude")], codex: Vec::new() };
        CameBack::at(dir, &homes, Some(GoOn::Itself), NOW - 1_000 * MIN, now, &HashSet::new())
    }

    fn fates(came: &CameBack) -> Vec<(PaneId, Fate)> {
        let mut all: Vec<_> = came.who.iter().map(|(pane, back)| (*pane, back.fate)).collect();
        all.sort_by_key(|(pane, _)| *pane);
        all
    }

    /// WHEN the app was killed while agents worked THEN the next start knows who goes on and who
    /// waits, and writes that down before anything else: killed again at once, nobody is lost, and
    /// then nobody goes on by himself.
    #[test]
    fn a_kill_and_another_at_once_lose_nobody() {
        let dir = folder();
        let agents = [entry(1, At::Works), entry(2, At::Asks), entry(3, At::Works)];
        left(dir.path(), None, NOW - 5 * MIN, Vec::new(), &agents);
        let came = start(dir.path(), NOW);
        let all = [(1, Fate::GoesOn), (2, Fate::Asked), (3, Fate::GoesOn)];
        assert_eq!(fates(&came), all);
        assert_eq!(came.who[&1].ended, Ended { how: How::Crash, at: NOW - 5 * MIN });
        assert_eq!(came.going_on(), HashSet::from([1, 3]));
        assert_eq!(came.note.hard, [NOW]);
        // The second run ends before it told anybody.
        let came = start(dir.path(), NOW + MIN);
        let held = Fate::Waits(Why::Twice);
        assert_eq!(fates(&came), [(1, held), (2, Fate::Asked), (3, held)]);
        // And so it stays, whatever ends the runs after that.
        let note = read(&dir.path().join(FILE)).unwrap();
        left(dir.path(), Some((Way::Quit, NOW + 2 * MIN)), NOW + 2 * MIN, note.hard, &note.agents);
        assert_eq!(
            fates(&start(dir.path(), NOW + 300 * MIN)),
            [(1, held), (2, Fate::Asked), (3, held)]
        );
    }

    /// WHEN the power fails hours after a start that came after a hard end THEN that is no second end
    /// close to the first, though the only agent at work was in a terminal and wrote nothing into the
    /// note meanwhile.
    #[test]
    fn a_long_turn_in_a_terminal_dates_a_power_cut() {
        let dir = folder();
        let project = dir.path().join("claude/projects/shop");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(format!("{}.jsonl", sid(1))), "{}\n").unwrap();
        let now = epoch_now_ms();
        let kept = Entry { kept: true, since: now - 239 * MIN, ..entry(1, At::Works) };
        left(dir.path(), None, now - 239 * MIN, vec![now - 240 * MIN], &[kept]);
        let homes = Homes { claude: vec![dir.path().join("claude")], codex: Vec::new() };
        // The transcript was written just now, and the computer started after that.
        let later = now + 5 * MIN;
        let (go_on, boot) = (Some(GoOn::Itself), now + 2 * MIN);
        let came = CameBack::at(dir.path(), &homes, go_on, boot, later, &HashSet::new());
        assert_eq!(came.who[&1].ended.how, How::PowerCut);
        assert!(came.who[&1].ended.at >= now - MIN);
        assert_eq!(fates(&came), [(1, Fate::GoesOn)]);
    }

    /// WHEN the app was quit THEN the agents of its chats go on just as well, and are told that; one
    /// whose terminal ran on until the computer went down hears of that end.
    #[test]
    fn a_quit_and_the_computers_end_are_told_apart() {
        let dir = folder();
        let kept = Entry { kept: true, ..entry(2, At::Works) };
        let quit = Some((Way::Quit, NOW - 2_000 * MIN));
        left(dir.path(), quit, NOW - 2_000 * MIN, Vec::new(), &[entry(1, At::Works), kept]);
        let came = start(dir.path(), NOW);
        assert_eq!(fates(&came), [(1, Fate::GoesOn), (2, Fate::GoesOn)]);
        assert_eq!((came.who[&1].ended.how, came.who[&2].ended.how), (How::Quit, How::Computer));
        assert!(came.note.hard.is_empty());
    }

    /// WHEN an agent's own transcript says that its turn was over THEN it is idle, though the note
    /// has it at work.
    #[test]
    fn one_that_got_done_without_the_app_stays_idle() {
        let dir = folder();
        let project = dir.path().join("claude/projects/shop");
        fs::create_dir_all(&project).unwrap();
        let at = chrono::DateTime::from_timestamp_millis((NOW - 3 * MIN) as i64).unwrap();
        let row = serde_json::json!({"type": "assistant", "timestamp": at.to_rfc3339(),
            "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": "Done"}]}});
        fs::write(project.join(format!("{}.jsonl", sid(1))), format!("{row}\n")).unwrap();
        left(
            dir.path(),
            None,
            NOW - 5 * MIN,
            Vec::new(),
            &[entry(1, At::Works), entry(2, At::Works)],
        );
        let came = start(dir.path(), NOW);
        assert_eq!(fates(&came), [(1, Fate::Idle), (2, Fate::GoesOn)]);
        assert_eq!(
            came.note.agents.iter().map(|e| e.pane.as_str()).collect::<Vec<_>>(),
            ["pane-2"]
        );
    }

    /// WHEN the note is half of one, or not there, THEN the start goes on without it and writes its
    /// own.
    #[test]
    fn a_note_that_does_not_read_holds_nothing_up() {
        let dir = folder();
        assert!(start(dir.path(), NOW).who.is_empty());
        fs::write(dir.path().join(FILE), r#"{"version": 1, "began": 5, "agen"#).unwrap();
        assert!(start(dir.path(), NOW).who.is_empty());
        assert_eq!(read(&dir.path().join(FILE)).unwrap().began, NOW);
    }
}
