use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use trunkr_core::layout::{Dir, Tabs};
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_core::palette::ThemeId;
use trunkr_core::theme_file::Palette;
use trunkr_pulse::bell::Kind;
use trunkr_pulse::memory::mangle_project_dir;
use trunkr_pulse::state::AgentState;
use trunkr_pulse::{Agent, PulseInfo, Status};
use trunkr_ui::MenuItem;

use super::super::pulse::tests::click_on;
use super::*;
use crate::config::AppConfig;
use crate::icons::PaneMark;

pub(in crate::workspace) const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

/// What a pane's start typed, where, and under which Claude Code folder.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct Start {
    pub(in crate::workspace) lines: Vec<String>,
    pub(in crate::workspace) cwd: PathBuf,
    pub(in crate::workspace) profile: Option<String>,
}

pub(in crate::workspace) struct Two {
    pub(in crate::workspace) tmp: tempfile::TempDir,
    pub(in crate::workspace) work: PathBuf,
    pub(in crate::workspace) starts: Arc<Mutex<Vec<Start>>>,
}

impl Two {
    /// The conversation's transcript under `account`, below its folder.
    pub(in crate::workspace) fn log(
        &self,
        view: &Entity<Workspace>,
        account: Option<&str>,
        cx: &mut Cx,
    ) -> PathBuf {
        let side = cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, account).unwrap());
        assert!(side.folder.starts_with(self.tmp.path()), "not the user's own");
        let project = mangle_project_dir(self.work.to_str().unwrap());
        side.folder.join("projects").join(project).join(format!("{SID}.jsonl"))
    }
}

pub(in crate::workspace) type Cx = VisualTestContext;

/// A window with panes 1 and 2 in a folder of a home of its own, accounts "Work" and "Play" of
/// Claude Code and "Shop" of Codex. Claude Code reported its conversation in pane 1, which is under
/// System. What starts from here on runs nothing and is noted.
pub(in crate::workspace) fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx, Two) {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("shop");
    std::fs::create_dir(&work).unwrap();
    let platform = trunkr_config::repair::Platform::current();
    let mut file = trunkr_config::store::ConfigFile::detached(platform);
    let claude = |id: &str, name: &str| json!({"id": id, "name": name, "kind": "login"});
    file.config.insert("claudeAccounts".into(), json!([claude("w", "Work"), claude("p", "Play")]));
    let codex = json!([{"id": "s", "name": "Shop", "kind": "login", "agent": "codex"}]);
    file.config.insert("agentAccounts".into(), codex);
    let mut launcher = crate::launch::Launcher::new(&file.config, None, None);
    launcher.set_home(tmp.path().join("home"));
    cx.update(|cx| {
        trunkr_ui::init(cx);
        cx.set_global(AppConfig(file));
        cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default()));
    });
    // The starts come back from threads of their own.
    cx.executor().allow_parking();
    let folder = work.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let launch = PaneLaunch { cwd: Some(folder.clone()), ..PaneLaunch::default() };
        let mut tabs = Tabs::new(&[(1, launch.clone())]);
        assert!(tabs.split(1, Dir::Row, 2, &launch) && tabs.rename(1, "fix"));
        let shells = [1, 2].map(|id| {
            let (mut shell, runs) = Shell::silent("");
            std::mem::forget(runs);
            shell.cwd = folder.clone();
            (id, launch.clone(), shell)
        });
        let mut ws = Workspace::new(tabs, shells.into(), launcher, false, window, cx);
        ws.boot = super::super::Boot::Gone;
        ws
    });
    let starts = noted_starts(&view, cx);
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| {
            ws.panes[&1].view.update(cx, |view, cx| view.set_status(claude_in(SID), cx));
            ws.activate(1, window, cx);
        });
    });
    cx.run_until_parked();
    (view, cx, Two { tmp, work, starts })
}

/// What starts in the window from here on runs nothing and is noted.
pub(in crate::workspace) fn noted_starts(
    view: &Entity<Workspace>,
    cx: &mut Cx,
) -> Arc<Mutex<Vec<Start>>> {
    let starts = Arc::new(Mutex::new(Vec::new()));
    let noted = starts.clone();
    let start = move |launched: Result<Launch, String>, _: Option<String>, _: Palette| {
        let launch = launched?;
        let profile = launch.spec.env.iter().rev().find(|(key, _)| key == "CLAUDE_CONFIG_DIR");
        let profile = profile.and_then(|(_, dir)| dir.clone());
        let cwd = launch.spec.cwd;
        noted.lock().unwrap().push(Start { lines: launch.lines, cwd: cwd.clone(), profile });
        let (mut shell, runs) = Shell::silent("started");
        shell.cwd = cwd;
        std::mem::forget(runs);
        Ok(shell)
    };
    cx.update(|_, cx| view.update(cx, |ws, _| ws.starts.on_thread = Some(Arc::new(start))));
    starts
}

pub(in crate::workspace) fn claude_in(sid: &str) -> PulseInfo {
    PulseInfo { status: Status::Idle, sid: Some(sid.into()), ..PulseInfo::default() }
}

pub(in crate::workspace) fn write(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// Runs the window until `done` holds, 10 s at most.
pub(in crate::workspace) fn until(cx: &mut Cx, what: &str, done: impl Fn(&mut Cx) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
}

pub(in crate::workspace) fn runs(view: &Entity<Workspace>, pane: PaneId, cx: &mut Cx) -> bool {
    cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).screen_text().contains("started"))
}

/// The Account list's names, and the one with the ✓.
fn accounts(view: &Entity<Workspace>, pane: PaneId, cx: &mut Cx) -> (Vec<String>, Option<String>) {
    let list = cx.update(|_, cx| view.update(cx, |ws, cx| ws.account_list(pane, cx)));
    let mut current = None;
    let names = list.iter().filter_map(|item| match item {
        MenuItem::Item { label, current: is, .. } => {
            if *is == Some(true) {
                current = Some(label.to_string());
            }
            Some(label.to_string())
        }
        _ => None,
    });
    (names.collect(), current)
}

fn pick(view: &Entity<Workspace>, pane: PaneId, name: &str, cx: &mut Cx) {
    let list = cx.update(|_, cx| view.update(cx, |ws, cx| ws.account_list(pane, cx)));
    let row = list.into_iter().find_map(|item| match item {
        MenuItem::Item { label, on_select, .. } if label.as_ref() == name => Some(on_select),
        _ => None,
    });
    cx.update(|window, cx| row.expect("no such account")(window, cx));
    cx.run_until_parked();
}

fn dialogs(cx: &mut Cx) -> usize {
    cx.update(|window, cx| {
        trunkr_ui::OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
    })
}

/// What was said: the messages that a pane needs the user, then the bell's news.
pub(in crate::workspace) fn news(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<(String, String)> {
    cx.update(|_, cx| {
        let messages = &view.read(cx).messages;
        let waits = messages.stack.visible().into_iter().filter(|c| c.kind == Kind::NeedsYou);
        let waits = waits.map(|c| (c.title.clone(), c.line.clone()));
        let news = messages.bell.news().iter().map(|e| (e.title.clone(), e.line.clone()));
        waits.chain(news).collect()
    })
}

pub(in crate::workspace) fn leaf_account(
    view: &Entity<Workspace>,
    pane: PaneId,
    cx: &mut Cx,
) -> Value {
    cx.update(|_, cx| view.read(cx).tabs.leaf(pane).unwrap()["accountId"].clone())
}

#[gpui::test]
fn the_accounts_are_those_of_the_agent_in_the_pane(cx: &mut TestAppContext) {
    let (view, cx, _two) = setup(cx);
    let list = |names: &[&str], current: &str| {
        let names = names.iter().chain(&["Agent settings"]).map(|n| (*n).to_owned());
        (names.collect::<Vec<_>>(), Some(current.to_owned()))
    };
    let claudes = list(&[OWN_LOGIN, "Work", "Play"], OWN_LOGIN);
    assert_eq!(accounts(&view, 1, cx), claudes);
    assert_eq!(accounts(&view, 2, cx), claudes, "no agent in it: Claude Code's");
    let set = |account: Option<&str>, info: Option<PulseInfo>, cx: &mut Cx| {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.panes.get_mut(&2).unwrap().launch.account = account.map(Into::into);
                if let Some(info) = info {
                    ws.panes[&2].view.update(cx, |view, cx| view.set_status(info, cx));
                }
            })
        });
        cx.run_until_parked();
    };
    set(Some("s"), None, cx);
    assert_eq!(accounts(&view, 2, cx), list(&[OWN_LOGIN, "Shop"], "Shop"), "its account's agent");
    let codex = PulseInfo { agent: Agent::Codex, ..PulseInfo::default() };
    set(Some("w"), Some(codex), cx);
    assert_eq!(accounts(&view, 2, cx), list(&[OWN_LOGIN, "Shop"], OWN_LOGIN), "Codex runs in it");
    set(Some("s"), Some(claude_in(SID)), cx);
    assert_eq!(accounts(&view, 2, cx), claudes, "Claude Code runs in it");
    // An agent that has one login for all.
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let pane = ws.panes.get_mut(&2).unwrap();
            pane.by_line = agents::find("gemini");
            let ended = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
            pane.view.update(cx, |view, cx| view.set_status(ended, cx));
        })
    });
    cx.run_until_parked();
    assert_eq!(accounts(&view, 2, cx), (Vec::new(), None));
    assert_eq!(cx.update(|_, cx| view.read(cx).account_value(2, cx)), None);
}

#[gpui::test]
fn a_picked_account_goes_on_with_the_conversation(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    let (from, to) = (two.log(&view, None, cx), two.log(&view, Some("w"), cx));
    write(&from, "{\"type\":\"user\"}\n");
    cx.update(|_, cx| {
        view.update(cx, |ws, _| {
            ws.panes.get_mut(&1).unwrap().launch.start_command = Some("claude --model opus".into());
        })
    });
    pick(&view, 1, OWN_LOGIN, cx);
    assert_eq!(dialogs(cx), 0, "the one it runs under");
    pick(&view, 1, "Work", cx);
    assert_eq!(dialogs(cx), 1);
    assert_eq!((two.starts.lock().unwrap().len(), to.exists()), (0, false), "nothing ends yet");
    cx.simulate_keystrokes("enter");
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx));
    // The command was never confirmed on this device, so the agent starts alone.
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert_eq!(start.lines, [format!("claude --resume {SID}")]);
    assert_eq!(start.cwd, two.work);
    assert!(to.starts_with(start.profile.unwrap()), "not under Work's folder");
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&from).unwrap());
    assert_eq!(leaf_account(&view, 1, cx), "w");
    cx.update(|window, cx| {
        let ws = view.read(cx);
        assert_eq!(ws.pane_label(1, cx), "fix");
        let pane = &ws.panes[&1];
        assert_eq!(pane.launch.account.as_deref(), Some("w"));
        assert!(pane.held.is_none(), "the card asks for a command that is not typed");
        let thread = Thread::new(Agent::Claude, SID);
        assert_eq!(pane.agent.remembered, thread, "a quit now would lose it");
        assert!(pane.view.read(cx).focus_handle().is_focused(window));
        assert!(ws.failover.is_empty() && ws.ssh_ended_look(1).is_none());
        assert_eq!(ws.hint_of(1).map(|(text, _)| text), Some("Now on Work".into()));
    });
    assert_eq!(news(&view, cx), []);
}

#[gpui::test]
fn a_switch_at_a_limit_holds_the_pane_and_tells_the_agent_to_go_on(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    write(&two.log(&view, None, cx), "{}\n");
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.move_pane(1, Some("w".into()), Say::Continue, window, cx);
            assert!(ws.ssh_ended_look(1).is_some(), "nothing covers it");
            assert_eq!(ws.cover_text(1).as_deref(), Some("Switching to Work\u{2026}"));
            assert_eq!(ws.pane_state(1, cx), Some(AgentState::NeedsYou));
            assert_eq!(ws.pane_mark(1, cx), PaneMark::Agent("claude"), "covered");
            // Another one meanwhile changes nothing.
            ws.move_pane(1, Some("p".into()), Say::Continue, window, cx);
        })
    });
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx));
    let mark = cx.update(|_, cx| view.read(cx).pane_mark(1, cx));
    assert_eq!(mark, PaneMark::Agent("claude"), "started, and not heard of yet");
    let lines = two.starts.lock().unwrap().pop().unwrap().lines;
    assert_eq!(lines, [format!("claude --resume {SID} \"Continue where you left off.\"")]);
    assert_eq!(leaf_account(&view, 1, cx), "w");
    assert!(two.starts.lock().unwrap().is_empty());
}

#[gpui::test]
fn a_conversation_that_cannot_be_copied_goes_on_where_it_was(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    write(&two.log(&view, None, cx), "{}\n");
    // A file where the account's conversations would go.
    let to = two.log(&view, Some("w"), cx);
    write(to.parent().unwrap().parent().unwrap(), "");
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.move_pane(1, Some("w".into()), Say::Continue, window, cx))
    });
    until(cx, "the pane under System", |cx| runs(&view, 1, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert_eq!((start.lines, start.profile), (vec![format!("claude --resume {SID}")], None));
    assert_eq!(leaf_account(&view, 1, cx), Value::Null);
    let said = news(&view, cx);
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].0, "fix");
    let line = "Could not switch to Work: Copying the conversation failed: ";
    assert!(said[0].1.starts_with(line), "{}", said[0].1);
}

#[gpui::test]
fn what_cannot_go_along_ends_nothing(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    write(&two.log(&view, None, cx), "{}\n");
    let shown = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).panes[&1].view.entity_id());
    let before = shown(cx);
    // Open under Work in the other pane.
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.panes.get_mut(&2).unwrap().launch.account = Some("w".into());
            ws.panes[&2].view.update(cx, |view, cx| view.set_status(claude_in(SID), cx));
        })
    });
    cx.run_until_parked();
    pick(&view, 1, "Work", cx);
    let why = |cx: &mut Cx| news(&view, cx).first().map(|(_, line)| line.clone());
    let line = "Could not switch to Work: The conversation is open in another pane";
    assert_eq!(why(cx).as_deref(), Some(line));
    // Another account's folder is free; the conversation's own is not there any more.
    std::fs::remove_dir(&two.work).unwrap();
    pick(&view, 1, "Play", cx);
    let line = "Could not switch to Play: The conversation's folder is gone";
    assert_eq!(why(cx).as_deref(), Some(line));
    assert_eq!((dialogs(cx), shown(cx)), (0, before));
    assert!(two.starts.lock().unwrap().is_empty());
}

#[gpui::test]
fn a_pane_nobody_said_a_word_in_just_restarts(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    // Claude Code names its conversation at once, and writes it with the first prompt.
    for (pane, name, account) in [(1, "Work", "w"), (2, "Play", "p")] {
        pick(&view, pane, name, cx);
        assert_eq!(dialogs(cx), 1);
        click_on("button:dialog-choice-1", cx);
        until(cx, "the pane's start", |cx| runs(&view, pane, cx));
        assert_eq!(two.starts.lock().unwrap().pop().unwrap().lines, Vec::<String>::new());
        assert_eq!(leaf_account(&view, pane, cx), account);
    }
    assert_eq!(news(&view, cx), []);
}

/// A conversation waits in pane 1, whose own program did not start: `held`, or for want of its
/// `account`.
fn wait_in(
    view: &Entity<Workspace>,
    account: Option<&str>,
    held: Option<&str>,
    cx: &mut Cx,
) -> Thread {
    let thread = Thread::new(Agent::Claude, SID).unwrap();
    cx.update(|_, cx| {
        view.update(cx, |ws, _| {
            let p = ws.panes.get_mut(&1).unwrap();
            p.launch.account = account.map(Into::into);
            p.account_error = account.map(|_| "The stored API key cannot be read".into());
            p.held = held.map(Into::into);
            p.agent.remembered = Some(thread.clone());
            p.agent.not_started();
            assert_eq!((&p.agent.remembered, &p.agent.waits), (&None, &Some(thread.clone())));
        })
    });
    thread
}

/// WHEN another account is picked for a pane whose conversation waits, as its own account cannot be
/// used or its command waits for a yes, THEN the pane goes on with that conversation there.
#[gpui::test]
fn a_conversation_that_waits_goes_along_to_another_account(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    for (own, held, name, id) in
        [(Some("p"), None, "Work", "w"), (None, Some("claude --model opus"), "Play", "p")]
    {
        let thread = wait_in(&view, own, held, cx);
        write(&two.log(&view, own, cx), "a word\n");
        pick(&view, 1, name, cx);
        assert_eq!(dialogs(cx), 1);
        click_on("button:dialog-choice-1", cx);
        until(cx, "the pane's start", |cx| runs(&view, 1, cx));
        let start = two.starts.lock().unwrap().pop().unwrap();
        assert_eq!(start.lines, [format!("claude --resume {SID}")], "to {name}");
        assert_eq!(leaf_account(&view, 1, cx), id);
        assert!(two.log(&view, Some(id), cx).exists(), "it was not taken along");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).panes[&1].agent.remembered, Some(thread));
        });
    }
    assert_eq!(news(&view, cx), []);
}

#[gpui::test]
fn a_pane_closed_on_its_way_stays_closed(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    write(&two.log(&view, None, cx), "{}\n");
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.move_pane(1, Some("w".into()), Say::Nothing, window, cx);
            ws.close_pane(1, window, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.failover.is_empty() && !ws.panes.contains_key(&1));
    });
    assert!(two.starts.lock().unwrap().is_empty());
}
