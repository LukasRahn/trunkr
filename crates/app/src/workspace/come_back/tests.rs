use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use trunkr_core::layout::Tabs;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::theme_file::Palette;
use trunkr_pulse::Agent;
use trunkr_pulse::come_back::note::FILE;
use trunkr_pulse::come_back::record::Asked;
use trunkr_pulse::come_back::{Ended, GO_ON_KEY, How};
use trunkr_pulse::queue;

use super::*;
use crate::config::AppConfig;
use crate::pane::Shell;
use crate::workspace::chat_unsent::tests::{shop, started};
use crate::workspace::projects::tests::change;

mod seen;

type Cx = VisualTestContext;
/// What a pane's start typed.
type Typed = Arc<Mutex<Vec<(PaneId, String)>>>;

const MIN: u64 = 60_000;

fn sid(id: PaneId) -> String {
    format!("7c1e5a3b-2d4f-4a6e-9b8c-{id:012}")
}

struct World {
    agent: Agent,
    tmp: tempfile::TempDir,
    folder: PathBuf,
    typed: Typed,
}

impl World {
    fn thread(&self, id: PaneId) -> Thread {
        Thread::new(self.agent, &sid(id)).unwrap()
    }

    /// Pane `id`'s agent, cut off in its turn by a crash ten minutes ago, and what becomes of it.
    fn back(&self, id: PaneId, fate: Fate) -> (PaneId, Back) {
        let now = epoch_now_ms();
        let at = if fate == Fate::Asked { At::Asks } else { At::Works };
        let entry = Entry {
            pane: leaf_id(id),
            thread: self.thread(id),
            at,
            since: now - 20 * MIN,
            agents: 0,
            commands: 1,
            kept: false,
            waits: None,
        };
        let ended = Ended { how: How::Crash, at: now - 10 * MIN };
        (id, Back { entry, fate, ended, asked: None })
    }

    /// Pane `id`'s agent as it reports.
    fn info(&self, status: Status, key: Key, id: PaneId) -> PulseInfo {
        let (agent, sid) = (self.agent, Some(sid(id)));
        PulseInfo { agent, status, key: Some(key), sid, ..PulseInfo::default() }
    }

    /// The lines that went into the panes, since the last look, each as pane and line.
    fn typed(&self) -> Vec<(PaneId, String)> {
        std::mem::take(&mut *self.typed.lock().unwrap())
    }

    /// Whoever started, since the last look.
    fn started(&self) -> Vec<PaneId> {
        self.typed().into_iter().map(|(id, _)| id).collect()
    }

    fn note(&self) -> Note {
        Note::read(&std::fs::read_to_string(self.tmp.path().join(FILE)).unwrap()).unwrap()
    }

    /// The panes in the note, with what they are at and why they wait.
    fn noted(&self) -> Vec<(String, At, Option<Why>)> {
        self.note().agents.into_iter().map(|e| (e.pane, e.at, e.waits)).collect()
    }
}

fn agent_line(folder: &Path, line: &str) -> PaneLaunch {
    PaneLaunch {
        start_command: Some(line.to_owned()),
        cwd: Some(folder.to_owned()),
        ..PaneLaunch::default()
    }
}

/// A window with panes 1 to `count`, each in a tab of its own, their conversations known and their
/// programs not started. What starts from here on runs nothing and is written down.
fn window(count: PaneId, cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx, World) {
    window_of(Agent::Claude, count, cx)
}

/// [`window`] with `agent` in its panes. OpenCode goes on with a conversation whatever is on disk.
fn window_of(
    agent: Agent,
    count: PaneId,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut Cx, World) {
    // By its true path: macOS' temp folder lies behind a link.
    let temp = std::env::temp_dir();
    let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
    let tmp = tempfile::tempdir_in(temp).unwrap();
    let folder = tmp.path().join("shop");
    std::fs::create_dir(&folder).unwrap();
    let mut file =
        trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
    file.config.insert("settings".into(), json!({"resumeSessions": true}));
    let mut launcher = crate::launch::Launcher::new(&file.config, None, None);
    launcher.set_home(tmp.path().join("home"));
    cx.update(|cx| {
        trunkr_ui::init(cx);
        cx.set_global(AppConfig(file));
    });
    // The starts come back from threads of their own.
    cx.executor().allow_parking();
    let at = folder.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let panes: Vec<(PaneId, PaneLaunch)> =
            (1..=count).map(|id| (id, agent_line(&at, agent.name()))).collect();
        let shells = panes.iter().map(|(id, launch)| {
            let (mut shell, runs) = Shell::silent("");
            std::mem::forget(runs);
            shell.cwd = at.clone();
            (*id, launch.clone(), shell)
        });
        let shells = shells.collect();
        let mut ws = Workspace::new(Tabs::new(&panes), shells, launcher, false, window, cx);
        ws.boot = super::super::Boot::Gone;
        ws
    });
    let typed: Typed = Arc::default();
    let writes = typed.clone();
    let start = move |launched: Result<Launch, String>, _: Option<String>, _: Palette| {
        let launch = launched?;
        let line = launch.lines.last().cloned().unwrap_or_default();
        // The conversation says whose it is.
        let whose = (1..=count).find(|id| line.contains(&sid(*id))).unwrap_or(0);
        writes.lock().unwrap().push((whose, line));
        let (mut shell, runs) = Shell::silent("started");
        shell.cwd = launch.spec.cwd;
        std::mem::forget(runs);
        Ok(shell)
    };
    change(&view, cx, |ws, window, cx| {
        window.activate_window();
        ws.starts.on_thread = Some(Arc::new(start));
        for id in 1..=count {
            ws.panes.get_mut(&id).unwrap().agent.remembered = Thread::new(agent, &sid(id));
        }
        ws.activate(1, window, cx);
    });
    (view, cx, World { agent, tmp, folder, typed })
}

/// The last run left `who`. Those that go on by themselves have not started yet.
fn comes_back(view: &Entity<Workspace>, who: Vec<(PaneId, Back)>, world: &World, cx: &mut Cx) {
    let file = world.tmp.path().join(FILE);
    let note = Note::begins(epoch_now_ms(), Vec::new());
    change(view, cx, |ws, window, cx| {
        let mut later = Vec::new();
        for (id, _) in who.iter().filter(|(_, back)| back.fate == Fate::GoesOn) {
            let line = agent_line(&world.folder, world.agent.name());
            let nothing = PaneLaunch::default();
            let mut launch = ws.launcher.launch_pane(*id, &line, &nothing, &[]).unwrap();
            launch.lines = vec![format!("claude --resume {}", sid(*id))];
            later.push((*id, Later::Starts(Box::new(launch), None)));
        }
        let came = CameBack { file, note, who: who.into_iter().collect() };
        ws.come_back(came, later, window, cx);
    });
    settle(cx);
}

/// What was started on a thread of its own is there.
/// All that goes on by itself is over, the starts on their threads too.
fn settle(cx: &mut Cx) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let starts = |cx: &mut Cx| {
        cx.update(|window, cx| {
            let ws = window.root::<Workspace>().flatten();
            ws.is_some_and(|ws| !ws.read(cx).starts.under_way.is_empty())
        })
    };
    let mut rounds = 0;
    while rounds < 5 || starts(cx) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
        rounds += 1;
    }
}

fn after(time: Duration, cx: &mut Cx) {
    cx.executor().advance_clock(time);
    settle(cx);
}

/// Pane `id`'s agent reports.
fn says_it(view: &Entity<Workspace>, id: PaneId, info: PulseInfo, cx: &mut Cx) {
    change(view, cx, |ws, _, cx| {
        ws.panes[&id].view.update(cx, |view, cx| view.set_status(info, cx));
    });
    settle(cx);
}

fn works(world: &World, view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) {
    says_it(view, id, world.info(Status::Working, Key::Thinking, id), cx);
}

fn rests(world: &World, view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) {
    says_it(view, id, world.info(Status::Idle, Key::Ready, id), cx);
}

fn steps(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<(PaneId, Step)> {
    cx.update(|_, cx| {
        let all = view.read(cx).who_comes_back();
        all.into_iter().map(|(id, comes)| (id, comes.step)).collect()
    })
}

/// The one line about those that wait: its title and what it says.
fn line(view: &Entity<Workspace>, cx: &mut Cx) -> Option<(String, String)> {
    cx.update(|_, cx| {
        let shown = view.read(cx).messages.stack.visible();
        let card = shown.into_iter().find(|card| card.key.as_deref() == Some(WAITS));
        card.map(|card| (card.title.clone(), card.line.clone()))
    })
}

/// WHEN the app comes back after a crash THEN those whose turn was cut off go on one after the
/// other, the pane in front first, each with its conversation and one word of what happened.
#[gpui::test]
fn they_go_on_one_after_the_other(cx: &mut TestAppContext) {
    let (view, cx, world) = window(3, cx);
    change(&view, cx, |ws, window, cx| ws.activate(2, window, cx));
    comes_back(&view, [1, 2, 3].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    let typed = world.typed();
    assert_eq!(typed.len(), 1, "all at once: {typed:?}");
    let (id, line) = &typed[0];
    assert_eq!(*id, 2, "not the pane in front");
    assert!(line.starts_with(&format!("claude --resume {} \"[Trunkr restarted] ", sid(2))));
    assert!(line.contains("stopped without a warning") && line.contains("1 background command of"));
    assert!(line.contains("do nothing twice"), "{line}");
    // It works: the next one's turn.
    works(&world, &view, 2, cx);
    after(PAUSE / 2, cx);
    works(&world, &view, 2, cx);
    assert!(world.started().is_empty(), "both at once");
    after(PAUSE / 2, cx);
    assert_eq!(world.started(), [1], "each word of the one before put it off");
    // That one says nothing: the last one does not wait for it for ever.
    after(TURN, cx);
    assert_eq!(world.started(), [3]);
    after(TURN, cx);
    assert!(world.started().is_empty(), "somebody started twice");
    let asks = cx.update(|_, cx| view.read(cx).question_of(1).is_some());
    assert!(!asks, "a card for one that goes on");
}

/// WHEN the user goes to a pane whose turn has not come THEN it goes on at once.
#[gpui::test]
fn the_pane_the_user_looks_at_does_not_wait_for_its_turn(cx: &mut TestAppContext) {
    let (view, cx, world) = window(3, cx);
    comes_back(&view, [1, 2, 3].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    assert_eq!(world.started(), [1]);
    change(&view, cx, |ws, window, cx| ws.activate(3, window, cx));
    settle(cx);
    assert_eq!(world.started(), [3]);
    after(TURN, cx);
    assert_eq!(world.started(), [2]);
}

/// WHEN an agent ran on in its kept terminal THEN it is told nothing, and is as at work as before.
#[gpui::test]
fn one_that_never_stopped_is_told_nothing(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    change(&view, cx, |ws, _, cx| {
        ws.panes[&1].view.update(cx, |view, _| view.pretend_ran_on());
    });
    let mut kept = world.back(1, Fate::GoesOn);
    kept.1.entry.kept = true;
    let file = world.tmp.path().join(FILE);
    let came = CameBack { file, note: Note::default(), who: [kept].into() };
    change(&view, cx, |ws, window, cx| ws.come_back(came, Vec::new(), window, cx));
    settle(cx);
    assert_eq!(steps(&view, cx), [(1, Step::RanOn)]);
    assert_eq!(world.noted(), [(leaf_id(1), At::Works, None)], "a crash now would lose it");
    after(SPOKEN, cx);
    assert!(world.started().is_empty() && steps(&view, cx).is_empty());
    assert_eq!(line(&view, cx), None);
    assert!(cx.update(|_, cx| view.read(cx).question_of(1).is_none()));
}

/// WHEN the app was quit while agents still waited for the user's go, and their terminals ran on,
/// THEN they wait again at the next start, one with its question.
#[gpui::test]
fn who_waits_still_does_after_a_quit(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 2, cx);
    let mut who = vec![world.back(1, Fate::Waits(Why::Twice)), world.back(2, Fate::Asked)];
    (who[0].1.entry.waits, who[1].1.entry.waits) = (Some(Why::Twice), Some(Why::Asked));
    change(&view, cx, |ws, _, cx| {
        for id in [1, 2] {
            ws.panes[&id].view.update(cx, |view, _| view.pretend_ran_on());
        }
    });
    comes_back(&view, who, &world, cx);
    after(SPOKEN, cx);
    assert_eq!(steps(&view, cx), [(1, Step::Waits(Why::Twice)), (2, Step::Asked)]);
    let waits =
        [(leaf_id(1), At::Works, Some(Why::Twice)), (leaf_id(2), At::Asks, Some(Why::Asked))];
    assert_eq!(world.noted(), waits);
    change(&view, cx, |ws, window, cx| ws.go_on_all(window, cx));
    settle(cx);
    let typed = world.typed();
    assert!(typed.len() == 1 && typed[0].1.contains("[Trunkr restarted]"), "{typed:?}");
}

/// WHEN it ended hard twice THEN nobody goes on by himself, one line says so, and its button lets
/// all go on, one after the other.
#[gpui::test]
fn twice_hard_holds_all_until_the_user_says_go(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 3, cx);
    let who = [1, 2, 3].map(|id| world.back(id, Fate::Waits(Why::Twice))).into();
    comes_back(&view, who, &world, cx);
    after(TURN * 3, cx);
    assert!(world.started().is_empty(), "somebody went on");
    let said = ("3 agents wait".to_owned(), Why::Twice.line().to_owned());
    assert_eq!(line(&view, cx), Some(said));
    let held = |id| (leaf_id(id), At::Works, Some(Why::Twice));
    assert_eq!(world.noted(), [held(1), held(2), held(3)], "the next start would forget them");
    // One of them alone, then the rest.
    change(&view, cx, |ws, window, cx| ws.go_on(2, window, cx));
    settle(cx);
    let typed = world.typed();
    assert!(typed.len() == 1 && typed[0].0 == 2 && typed[0].1.contains("[Trunkr restarted]"));
    works(&world, &view, 2, cx);
    assert!(world.started().is_empty());
    change(&view, cx, |ws, window, cx| ws.go_on_all(window, cx));
    settle(cx);
    assert_eq!(world.started(), [1]);
    assert_eq!(line(&view, cx), None);
    works(&world, &view, 1, cx);
    after(PAUSE, cx);
    assert_eq!(world.started(), [3]);
}

/// WHEN an agent waited for the user THEN its question is up again and nothing starts; "Ask again"
/// lets it put it for itself, and nothing else.
#[gpui::test]
fn one_that_asked_comes_back_with_its_question(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 2, cx);
    let asked = Asked { wanted: "It wants to run", what: "git push origin main".into() };
    let mut waits = world.back(1, Fate::Asked);
    waits.1.asked = Some(asked);
    comes_back(&view, vec![waits, world.back(2, Fate::Asked)], &world, cx);
    after(TURN * 3, cx);
    assert!(world.started().is_empty(), "it went on without an answer");
    let card =
        |id, cx: &mut Cx| cx.update(|_, cx| view.read(cx).question_of(id).map(|(asks, _)| asks));
    assert!(card(1, cx).is_some() && card(2, cx).is_some(), "no question");
    assert_eq!(steps(&view, cx), [(1, Step::Asked), (2, Step::Asked)]);
    assert_eq!(world.noted().iter().map(|n| n.1).collect::<Vec<_>>(), [At::Asks, At::Asks]);
    change(&view, cx, |ws, window, cx| ws.go_on(1, window, cx));
    settle(cx);
    let typed = world.typed();
    assert_eq!(typed.len(), 1);
    assert!(typed[0].1.contains("Put it to them again") && !typed[0].1.contains("go on with your"));
    // The other one the user lets be: nobody asks about it again.
    change(&view, cx, |ws, window, cx| ws.stays_put(2, window, cx));
    settle(cx);
    after(GAP * 2, cx);
    assert!(steps(&view, cx).iter().all(|(id, _)| *id == 1));
    assert_eq!(world.noted().len(), 1);
}

/// WHEN the user starts something else in the pane THEN its agent is not told to go on; one that
/// only its folder held goes on when it starts again with its conversation.
#[gpui::test]
fn what_the_user_starts_is_the_users(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 2, cx);
    let who = vec![world.back(1, Fate::Waits(Why::Twice)), world.back(2, Fate::Waits(Why::Folder))];
    comes_back(&view, who, &world, cx);
    // Its conversation, as a start that came to nothing leaves it.
    change(&view, cx, |ws, window, cx| {
        for id in [1, 2] {
            let agent = &mut ws.panes.get_mut(&id).unwrap().agent;
            agent.waits = agent.remembered.take();
        }
        for id in [1, 2] {
            let launch = ws.panes[&id].launch.clone();
            ws.start_pane(id, launch, window, cx);
        }
    });
    settle(cx);
    let typed = world.typed();
    let of = |id: PaneId| typed.iter().find(|(one, _)| *one == id).map(|(_, line)| line.as_str());
    assert_eq!(of(1), Some(format!("opencode --session {}", sid(1)).as_str()));
    assert!(of(2).is_some_and(|line| line.contains("[Trunkr restarted]")), "{typed:?}");
    assert!(matches!(steps(&view, cx)[..], [(2, Step::Told(_))]));
}

/// WHEN one that was told does not get to work, or its turn breaks off THEN it waits and says why,
/// and works again as soon as it does.
#[gpui::test]
fn one_that_does_not_get_on_says_why(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, [1, 2].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    works(&world, &view, 1, cx);
    let broke = PulseInfo { failed: true, ..world.info(Status::Idle, Key::Ready, 1) };
    says_it(&view, 1, broke, cx);
    assert_eq!(steps(&view, cx)[0], (1, Step::Waits(Why::Failed)));
    after(PAUSE, cx);
    after(SILENT, cx);
    assert_eq!(steps(&view, cx)[1], (2, Step::Waits(Why::Silent)));
    after(GAP, cx);
    let waits = |id, why| (leaf_id(id), At::Works, Some(why));
    assert_eq!(world.noted(), [waits(1, Why::Failed), waits(2, Why::Silent)]);
    works(&world, &view, 1, cx);
    works(&world, &view, 2, cx);
    assert!(steps(&view, cx).is_empty());
}

/// WHEN an agent begins and ends its work THEN that is written down as it happens, once each, and
/// not again while nothing changes; and whoever the user stopped is not in it.
#[gpui::test]
fn who_is_at_work_is_written_down_as_it_changes(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, Vec::new(), &world, cx);
    works(&world, &view, 1, cx);
    after(GAP, cx);
    assert_eq!(world.noted(), [(leaf_id(1), At::Works, None)]);
    let entry = &world.note().agents[0];
    assert_eq!((&entry.thread, entry.kept), (&world.thread(1), false));
    let was = std::fs::read(world.tmp.path().join(FILE)).unwrap();
    // It goes on, for a long time.
    for _ in 0..20 {
        works(&world, &view, 1, cx);
        after(Duration::from_secs(5), cx);
    }
    assert_eq!(std::fs::read(world.tmp.path().join(FILE)).unwrap(), was, "it is written steadily");
    says_it(&view, 1, world.info(Status::Waiting, Key::Input, 1), cx);
    works(&world, &view, 2, cx);
    after(GAP, cx);
    assert_eq!(world.noted(), [(leaf_id(1), At::Asks, None), (leaf_id(2), At::Works, None)]);
    rests(&world, &view, 1, cx);
    rests(&world, &view, 2, cx);
    after(GAP, cx);
    assert_eq!(world.noted(), []);
    assert_eq!(world.note().end, None, "a kill now would read as a quit");
}

/// WHEN a turn runs for long and nothing changes THEN the note is written again now and then, so that
/// a hard end is dated right; not for one that waits for the user.
#[test]
fn a_long_turn_keeps_the_note_young() {
    let entry = |waits| Entry {
        pane: leaf_id(1),
        thread: Thread::new(Agent::Claude, &sid(1)).unwrap(),
        at: At::Works,
        since: 1,
        agents: 0,
        commands: 0,
        kept: true,
        waits,
    };
    let page = |waits, age: Duration| {
        let mut note = Note::begins(epoch_now_ms() - age.as_millis() as u64, Vec::new());
        note.agents = vec![entry(waits)];
        let mut book = Book::new("at-work.json".into(), note);
        book.page(vec![entry(waits)], None).is_some()
    };
    assert!(!page(None, ALIVE / 2) && page(None, ALIVE * 2));
    assert!(!page(Some(Why::Twice), ALIVE * 2));
}

/// WHEN the app is quit THEN the note says so and who was at work, and nothing changes that any
/// more: that they all stop is no end of their work.
#[gpui::test]
fn a_quit_says_so_and_who_was_at_work(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, Vec::new(), &world, cx);
    works(&world, &view, 1, cx);
    works(&world, &view, 2, cx);
    change(&view, cx, |ws, _, cx| {
        ws.panes[&2].view.update(cx, |view, _| view.pretend_on_holder());
        ws.quit.under_way = true;
        ws.note_end(false, cx);
    });
    let note = world.note();
    assert_eq!(note.end.map(|(way, _)| way), Some(Way::Quit));
    assert_eq!(note.agents.iter().map(|e| e.kept).collect::<Vec<_>>(), [false, true]);
    rests(&world, &view, 1, cx);
    change(&view, cx, |ws, _, cx| {
        ws.note_work(cx);
        ws.note_end(true, cx);
    });
    after(GAP, cx);
    assert_eq!(world.note(), note);
}

/// WHEN agents are at work and the app is quit THEN its question counts those that end and go on by
/// themselves: not the one that waits for the user, nor the one that a kept terminal keeps, and
/// nobody once the user wants to be asked.
#[gpui::test]
fn the_quits_question_counts_who_goes_on(cx: &mut TestAppContext) {
    let (view, cx, world) = window(3, cx);
    comes_back(&view, Vec::new(), &world, cx);
    works(&world, &view, 1, cx);
    works(&world, &view, 2, cx);
    says_it(&view, 3, world.info(Status::Waiting, Key::Input, 3), cx);
    change(&view, cx, |ws, _, cx| {
        ws.panes[&2].view.update(cx, |view, _| view.pretend_on_holder());
        assert_eq!((ws.how_many_go_on(false, cx), ws.how_many_go_on(true, cx)), (1, 2));
        crate::config::set_setting(cx, GO_ON_KEY, json!("ask"));
        assert_eq!(ws.how_many_go_on(true, cx), 0);
    });
}

/// WHEN the computer signs the user out THEN the note says that it was the computer.
#[gpui::test]
fn the_computers_end_is_the_computers(cx: &mut TestAppContext) {
    let (view, cx, world) = window(1, cx);
    comes_back(&view, Vec::new(), &world, cx);
    works(&world, &view, 1, cx);
    change(&view, cx, |ws, _, cx| ws.note_end(false, cx));
    let note = world.note();
    assert_eq!(note.end.map(|(way, _)| way), Some(Way::Computer));
    assert_eq!(note.agents.len(), 1);
}

/// WHEN an agent goes on whose helper was at work too THEN it hears where that one is.
#[gpui::test]
fn helpers_are_named_to_the_one_that_started_them(cx: &mut TestAppContext) {
    let (view, cx, world) = window(3, cx);
    change(&view, cx, |ws, _, _| {
        for (helper, name) in [(2, "Tests"), (3, "Docs")] {
            ws.tabs.set_starter(helper, Some(1));
            assert!(ws.tabs.rename(helper, name));
        }
    });
    let who =
        vec![world.back(1, Fate::GoesOn), world.back(2, Fate::GoesOn), world.back(3, Fate::Asked)];
    comes_back(&view, who, &world, cx);
    let (id, line) = world.typed().remove(0);
    assert_eq!(id, 1);
    assert!(line.contains("The pane Tests that you started goes on by itself too."), "{line}");
    assert!(line.contains("The pane Docs that you started waits for the user."), "{line}");
}

/// WHEN another agent left a text for a chat that waits for the user THEN it waits with it, and is
/// told once the user has answered.
#[gpui::test]
fn a_text_of_another_agent_starts_nobody_who_waits(cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    let (view, chat, cx) = started(data.path(), &folder, &key, cx);
    let agent = Agent::Claude;
    let world = World { agent, tmp: data, folder: folder.into(), typed: Typed::default() };
    let left = |ws: &Workspace| queue::list(&ws.launcher.queue_root().unwrap(), &leaf_id(1)).len();
    change(&view, cx, |ws, window, cx| {
        ws.launcher.set_queues(world.tmp.path().into(), "key");
        let back = world.back(1, Fate::Asked).1;
        ws.comes_back.who.insert(1, Comes::new(back, Step::Asked));
        let root = ws.launcher.queue_root().unwrap();
        queue::enqueue(&root, &leaf_id(1), "Are you done?").unwrap();
        chat.update(cx, |chat, cx| chat.stands(cx));
        assert!(chat.read(cx).is_free(), "it would take it");
        ws.feed_chat(1, cx);
        assert_eq!(left(ws), 1, "it goes on with its question open");
        // Its No does.
        ws.stays_put(1, window, cx);
        assert_eq!(left(ws), 0);
    });
}

/// WHEN a chat's turn is over and what it started runs on THEN it is at work, unless the user stopped
/// that turn: after a restart it stays stopped.
#[gpui::test]
fn a_chat_the_user_stopped_is_not_at_work(cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    let (view, chat, cx) = started(data.path(), &folder, &key, cx);
    let mut turn = |ends: serde_json::Value| {
        let calls = json!([{"type": "tool_use", "id": "t1", "name": "Agent", "input": {}}]);
        let starts = json!({"type": "system", "subtype": "task_started", "task_id": "a1",
            "tool_use_id": "t1", "task_type": "local_agent", "description": "Count files",
            "is_backgrounded": true});
        let says = json!({"type": "assistant", "message": {"id": "m1", "content": calls}});
        change(&view, cx, |_, _, cx| {
            chat.update(cx, |chat, cx| {
                chat.stands(cx);
                chat.hears_lines(&[says, starts, ends], cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| view.read(cx).at(1, cx))
    };
    let done = json!({"type": "result", "subtype": "success", "result": ""});
    assert_eq!(turn(done), Some((At::Runs, 1, 0)));
    let stopped = json!({"type": "result", "subtype": "error_during_execution",
        "terminal_reason": "aborted_streaming", "is_error": true});
    assert_eq!(turn(stopped), None);
}

/// WHEN the app ends while the programs of its panes rest for their folder's new name THEN it is
/// known who was at work, and they go on after the next start.
#[gpui::test]
fn an_agent_at_rest_for_its_folders_name_was_at_work(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    says_it(&view, 1, world.info(Status::Working, Key::Thinking, 1), cx);
    says_it(&view, 2, world.info(Status::Done, Key::Done, 2), cx);
    let at_work = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).at_work(cx));
    let before = at_work(cx);
    assert_eq!(
        before.iter().map(|e| (&*e.pane, e.at)).collect::<Vec<_>>(),
        [("pane-1", At::Works)]
    );
    change(&view, cx, |ws, window, cx| {
        let mut ending = crate::workspace::failover::rest::Ending::now();
        for pane in [1, 2] {
            assert!(ws.rest_pane(pane, &mut ending, window, cx).is_some());
        }
    });
    assert_eq!(at_work(cx), before);
}

/// WHEN a pane that waits for its turn, or for the user, closes THEN nothing starts for it and
/// nobody asks about it.
#[gpui::test]
fn a_pane_that_closes_takes_its_word_along(cx: &mut TestAppContext) {
    let (view, cx, world) = window(4, cx);
    let who = vec![
        world.back(1, Fate::GoesOn),
        world.back(2, Fate::GoesOn),
        world.back(3, Fate::Waits(Why::Setting)),
        world.back(4, Fate::Waits(Why::Setting)),
    ];
    comes_back(&view, who, &world, cx);
    assert_eq!(world.started(), [1]);
    assert_eq!(line(&view, cx), Some(("2 agents wait".into(), "Since the restart".into())));
    change(&view, cx, |ws, _, cx| {
        ws.gone_for_good(2, cx);
        ws.gone_for_good(3, cx);
        ws.gone_for_good(4, cx);
    });
    after(TURN * 2, cx);
    assert!(world.started().is_empty());
    assert_eq!(line(&view, cx), None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !world.noted().iter().all(|(pane, ..)| *pane == leaf_id(1)) {
        assert!(Instant::now() < deadline, "{:?}", world.noted());
        after(GAP, cx);
    }
}
