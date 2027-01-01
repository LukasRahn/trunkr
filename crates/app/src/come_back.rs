//! The start's side of going on after a restart (`trunkr_pulse::come_back`): what the last run wrote
//! down of the agents at work is read before a pane starts, and with their own records it says what
//! becomes of each. This run's note takes its place before anybody is told anything, so an app that
//! ends at every start is seen to. The workspace does the rest (`workspace::come_back`).
//!
//! Before 0.74.0 no run wrote such a note, and the chats' agents ended with the app: at the first
//! start after that update the saved session says who was at work ([`of_session`]).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use trunkr_config::atomic::write_atomic;
use trunkr_config::repair::Config;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, pane_of};
use trunkr_core::onboarding::{Version, parse_version};
use trunkr_core::session::{self, Conversation};
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::accounts::accounts_of;
use trunkr_pulse::agent_session::{LeftState, Thread, left_states, resume_sessions_on};
use trunkr_pulse::come_back::note::{FILE, LARGEST, Note};
use trunkr_pulse::come_back::record::{Asked, Homes, Record, Said};
use trunkr_pulse::come_back::{At, Ended, Entry, Fate, GoOn, Way, Why, fate, twice};
use trunkr_pulse::state::AgentState;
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
        let (homes, now) = (homes(config), epoch_now_ms());
        let last = match fs::exists(dir.join(FILE)) {
            Ok(false) => of_session(config, &homes, now),
            _ => read(&dir.join(FILE)),
        };
        Self::at(dir, last, &homes, go_on, boot, now, cut)
    }

    /// `last`: what the run before this one wrote down.
    fn at(
        dir: &Path,
        last: Option<Note>,
        homes: &Homes,
        go_on: Option<GoOn>,
        boot: u64,
        now: u64,
        cut: &HashSet<PaneId>,
    ) -> CameBack {
        let file = dir.join(FILE);
        let (mut hard, mut who) = (Vec::new(), HashMap::new());
        if let Some(mut last) = last {
            // Whatever the note says of them: they ran on until now.
            let till_now = |entry: &Entry| pane_of(&entry.pane).is_some_and(|p| cut.contains(&p));
            last.agents.iter_mut().for_each(|entry| entry.kept |= till_now(entry));
            let look = |entry: &Entry| homes.look(&entry.thread, entry.since);
            let looks: Vec<(Record, u64)> = last.agents.iter().map(look).collect();
            // A terminal's agent can have lived longer than the app, but not than the computer.
            let power = last.end.is_none() && boot > last.written;
            let own = last.agents.iter().zip(&looks).filter(|(entry, _)| power || !entry.kept);
            let alive = own.map(|(_, (_, seen))| *seen).max().unwrap_or_default().min(now);
            let ended = Ended::of(last.end, last.written, boot, alive);
            hard = last.hard;
            let twice = twice(ended, &hard);
            if ended.how.hard() {
                hard.push(now);
            }
            for (mut entry, (record, seen)) in last.agents.into_iter().zip(looks) {
                let Some(pane) = pane_of(&entry.pane) else { continue };
                let till_now = till_now(&entry);
                let alone = entry.kept && !till_now;
                let own = if alone { ended.of_kept(boot, seen.min(now)) } else { ended };
                let fate =
                    go_on.map(|go_on| fate(&entry, ended, own, record, go_on, twice, till_now));
                let fate = fate.unwrap_or(Fate::Idle);
                // Nothing of it runs any more.
                entry.kept &= !till_now;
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

/// The first version that writes a note.
const WRITES: Version = Version { major: 0, minor: 74, patch: 0 };
/// What the last run of an older version was at goes on for so long after it (ms).
const LATELY: u64 = 24 * 60 * 60 * 1000;
/// An agent's file can be a moment older than the word of what it does (ms).
const APART: u64 = 2_000;

/// Whose chat was at work as an older version than [`WRITES`] ended, which wrote no note: the session
/// that it saved has what each agent did, and the agent's own record has to bear that out.
fn of_session(config: &Config, homes: &Homes, now: u64) -> Option<Note> {
    let seen = config.get("ui")?.get("lastSeenVersion")?.as_str().and_then(parse_version)?;
    if seen >= WRITES {
        return None;
    }
    let left = left_states(config.get("lastLayout"));
    let session = session::restore(config)?;
    let leaves = session.tabs.iter().flat_map(|tab| trunkr_core::tree::all_leaves(&tab.tree));
    let mut end = 0;
    let works = leaves.filter_map(|leaf| {
        let launch = PaneLaunch::of_leaf(leaf);
        let id = leaf.get("id")?.as_str()?;
        let (agent, talk) = session.sessions.get(&pane_of(id)?)?;
        let thread =
            Thread::recorded(agent, talk).filter(|_| launch.chat && launch.ssh.is_none())?;
        let LeftState { state, since, .. } = *left.get(&pane_of(id)?)?;
        let at = match state {
            AgentState::Working => At::Works,
            AgentState::NeedsYou => homes.asked(&thread).map(|_| At::Asks)?,
            AgentState::Done => return None,
        };
        let (record, wrote) = homes.look(&thread, since);
        // A message that it never got is nowhere any more.
        let unread = record.said == Said::Over && record.at < since;
        if unread || wrote + APART < since || wrote + LATELY < now {
            return None;
        }
        end = end.max(wrote);
        let pane = id.to_owned();
        Some(Entry { pane, thread, at, since, agents: 0, commands: 0, kept: false, waits: None })
    });
    let agents: Vec<Entry> = works.collect();
    let end = end.min(now);
    let note =
        Note { began: end, written: end, end: Some((Way::Update, end)), hard: vec![], agents };
    (!note.agents.is_empty()).then_some(note)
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
    use serde_json::{Value, json};
    use trunkr_pulse::come_back::How;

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
        let (last, boot) = (read(&dir.join(FILE)), NOW - 1_000 * MIN);
        CameBack::at(dir, last, &homes, Some(GoOn::Itself), boot, now, &HashSet::new())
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
        let last = read(&dir.path().join(FILE));
        let came = CameBack::at(dir.path(), last, &homes, go_on, boot, later, &HashSet::new());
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

    /// WHEN an agent ran on without the app until this start ended it THEN what its own record says
    /// since counts, though the note has nothing that it was to run on; one whose record nobody reads
    /// waits. None of them counts as one that runs.
    #[test]
    fn one_that_ran_on_until_the_start_is_judged_by_what_it_did() {
        let dir = folder();
        let project = dir.path().join("claude/projects/shop");
        fs::create_dir_all(&project).unwrap();
        let at = chrono::DateTime::from_timestamp_millis((NOW - 3 * MIN) as i64).unwrap();
        let row = json!({"type": "assistant", "timestamp": at.to_rfc3339(),
            "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": "Done"}]}});
        fs::write(project.join(format!("{}.jsonl", sid(1))), format!("{row}\n")).unwrap();
        let open = Thread::new(Agent::OpenCode, "ses_4f1e5a3b2d4f4a6e").unwrap();
        let agents = [
            entry(1, At::Runs),
            entry(2, At::Works),
            Entry { kept: true, thread: open, ..entry(3, At::Works) },
        ];
        left(dir.path(), Some((Way::Quit, NOW - 5 * MIN)), NOW - 5 * MIN, Vec::new(), &agents);
        let homes = Homes { claude: vec![dir.path().join("claude")], codex: Vec::new() };
        let (last, boot) = (read(&dir.path().join(FILE)), NOW - 1_000 * MIN);
        let (go_on, cut) = (Some(GoOn::Itself), HashSet::from([1, 2, 3]));
        let came = CameBack::at(dir.path(), last, &homes, go_on, boot, NOW, &cut);
        let unseen = Fate::Waits(Why::Unseen);
        assert_eq!(fates(&came), [(1, Fate::Idle), (2, Fate::GoesOn), (3, unseen)]);
        assert!(came.who.values().all(|back| !back.entry.kept && back.ended.how == How::Quit));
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

    /// The session an older version saved, with a chat each that did `states`; `chat`: whether they are
    /// chats.
    fn saved(version: &str, states: &[(usize, &str, u64)], chat: bool) -> Config {
        let tabs = states.iter().map(|(n, is, since)| {
            let leaf = json!({"type": "leaf", "id": format!("pane-{n}"), "chat": chat,
                "cwd": "/shop", "startCommand": "claude", "agentSession": sid(*n),
                "agentState": {"is": is, "since": since, "seen": false}});
            json!({"id": format!("tab-{n}"), "title": "shop", "tree": leaf})
        });
        let tabs: Vec<Value> = tabs.collect();
        let mut config = Config::new();
        config.insert("lastLayout".into(), json!({"tabs": tabs, "activeTabIndex": 0}));
        config.insert("ui".into(), json!({"lastSeenVersion": version}));
        config
    }

    /// WHEN the app was updated from a version that wrote no note THEN the chats that the update cut
    /// off in a turn go on by themselves, as their own records bear out, and nobody else does: not one
    /// that was done, or got done, or whose file is from before, nor a terminal's agent, which ran on.
    #[test]
    fn the_first_update_cuts_no_chat_off() {
        let dir = folder();
        let project = dir.path().join("claude/projects/shop");
        fs::create_dir_all(&project).unwrap();
        let now = epoch_now_ms();
        let time = |ms: u64| chrono::DateTime::from_timestamp_millis(ms as i64).unwrap();
        let says = |ago: u64, reason: &str, what: Value| {
            json!({"type": "assistant", "timestamp": time(now - ago).to_rfc3339(),
                "message": {"id": "m", "stop_reason": reason, "content": [what]}})
        };
        let text = || json!({"type": "text", "text": "Done"});
        let call =
            json!({"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": "ls"}});
        let rows = [
            (1, says(MIN, "tool_use", call.clone())),
            (2, says(MIN, "end_turn", text())),
            (3, says(MIN, "tool_use", call.clone())),
            (4, says(MIN, "end_turn", text())),
            (5, says(20 * MIN, "end_turn", text())),
        ];
        for (n, row) in rows {
            fs::write(project.join(format!("{}.jsonl", sid(n))), format!("{row}\n")).unwrap();
        }
        let since = now - 10 * MIN;
        // 6 has no file, and 7's is from before what it is said to do.
        fs::write(project.join(format!("{}.jsonl", sid(7))), "{}\n").unwrap();
        let states = [
            (1, "working", since),
            (2, "done", since),
            (3, "needsYou", since),
            (4, "working", since),
            (5, "working", since),
            (6, "working", since),
            (7, "working", now + MIN),
        ];
        let homes = Homes { claude: vec![dir.path().join("claude")], codex: Vec::new() };
        let last = |version, chat, now| of_session(&saved(version, &states, chat), &homes, now);
        let note = last("0.73.1", true, now).expect("nobody was at work");
        let at = |n: usize, at| Entry { at, since, ..entry(n, at) };
        assert_eq!(note.agents, [at(1, At::Works), at(3, At::Asks), at(4, At::Works)]);
        assert!(matches!(note.end, Some((Way::Update, at)) if at <= now && at + MIN > now));
        let go_on = Some(GoOn::Itself);
        let came = CameBack::at(dir.path(), Some(note), &homes, go_on, 0, now, &HashSet::new());
        assert_eq!(fates(&came), [(1, Fate::GoesOn), (3, Fate::Asked), (4, Fate::Idle)]);
        // From now on there is a note.
        assert!(fs::exists(dir.path().join(FILE)).unwrap());
        for other in [
            last("0.74.0", true, now),
            last("", true, now),
            last("0.73.1", false, now),
            last("0.73.1", true, now + 2 * LATELY),
        ] {
            assert_eq!(other, None);
        }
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
