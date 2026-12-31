use std::path::Path;

use gpui::{Entity, TestAppContext};
use serde_json::json;
use trunkr_core::agents::find;
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_pulse::handoff::TICK_MS;
use trunkr_pulse::{Key, PulseInfo, Status};
use trunkr_ui::MenuItem;

use super::super::failover::tests::{Cx, SID, Two, claude_in, setup, until, write};
use super::*;
use crate::agents::Agents;
use crate::config::AppConfig;

/// `setup`'s window with `ids` installed and a data folder of its own. Claude Code is not asked for
/// a summary: Agent status is off.
fn installed<'a>(
    cx: &'a mut TestAppContext,
    ids: &[&str],
) -> (Entity<Workspace>, &'a mut Cx, Two, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    let (view, cx, two) = setup(cx);
    let found = ids.iter().filter_map(|id| find(id)).map(|def| (def, def.commands[0])).collect();
    cx.update(|_, cx| {
        cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) });
        let mut file = crate::config::load_isolated(data.path());
        for key in ["claudeAccounts", "agentAccounts"] {
            file.config.insert(key.into(), cx.global::<AppConfig>().0.config[key].clone());
        }
        cx.set_global(AppConfig(file));
    });
    cx.run_until_parked();
    (view, cx, two, data)
}

fn goes(id: &str, account: Option<&str>, chat: bool) -> Goes {
    let account = account.map(str::to_owned);
    Goes { def: find(id).unwrap(), account, choice: None, chat }
}

/// WHEN the menu of a pane opens THEN "Continue with…" has every installed agent under each of its
/// accounts, the pane's own agent and account first, and says how the new one learns of it.
#[gpui::test]
fn every_installed_agent_can_go_on(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = installed(cx, &["codex", "claude", "gemini"]);
    let rows = |cx: &mut Cx| {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let row = |item: MenuItem| match item {
                    MenuItem::Item { label, right, .. } => {
                        Some((label.to_string(), right.unwrap_or_default().to_string()))
                    }
                    MenuItem::Note(note) => Some((note.to_string(), String::new())),
                    _ => None,
                };
                ws.continue_rows(1, cx).into_iter().filter_map(row).collect::<Vec<_>>()
            })
        })
    };
    let reads = "It reads the end of this conversation";
    let want = [
        ("Claude Code", OWN_LOGIN),
        ("Claude Code", "Work"),
        ("Claude Code", "Play"),
        ("Codex", OWN_LOGIN),
        ("Codex", "Shop"),
        ("Gemini CLI", ""),
        (reads, ""),
    ];
    let gemini = find("gemini").unwrap().name;
    let want = want.map(|(name, right)| match name {
        "Gemini CLI" => (gemini.to_owned(), String::new()),
        _ => (name.to_owned(), right.to_owned()),
    });
    assert_eq!(rows(cx), want);
    view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().launch.account = Some("p".into()));
    assert_eq!(rows(cx)[0], ("Claude Code".to_owned(), "Play".to_owned()));
    // A plain shell has nothing to go on with.
    let shell = cx.update(|_, cx| view.update(cx, |ws, cx| ws.continue_item(2, cx).is_none()));
    assert!(shell, "a shell without an agent has the row");
}

/// WHEN another agent goes on where Claude Code is THEN it starts beside it in the same folder,
/// under the account picked, and its first words name a file with the end of the conversation; the
/// start line it keeps is the plain one.
#[gpui::test]
fn another_agent_reads_the_conversation(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    let said = |role: &str, id: &str, after: Option<&str>, text: &str| {
        let message = json!({"role": role, "content": [{"type": "text", "text": text}]});
        let row = json!({"type": role, "uuid": id, "parentUuid": after, "sessionId": SID,
            "message": message});
        row.to_string()
    };
    let lines = [
        said("user", "a", None, "Fix the cart"),
        said("assistant", "b", Some("a"), "The cart adds up again now"),
    ];
    write(&two.log(&view, None, cx), &(lines.join("\n") + "\n"));
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.continue_with(1, goes("codex", Some("s"), false), window, cx))
    });
    until(cx, "the other agent's start", |_| !two.starts.lock().unwrap().is_empty());
    let start = two.starts.lock().unwrap()[0].clone();
    assert_eq!(start.cwd, two.work);
    let line = start.lines.last().unwrap().clone();
    assert!(line.starts_with("codex \"You take over from Claude Code, "), "{line}");
    let dir = data.path().join(trunkr_pulse::handoff::HANDOFFS_DIR);
    let file = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    assert!(line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line}");
    let told = std::fs::read_to_string(&file).unwrap();
    assert!(told.contains("> Fix the cart") && told.contains("adds up again now"), "{told}");
    // It is known by its name as one that goes after a while.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(8 * 24 * 60 * 60);
    trunkr_pulse::handoff::clear_ends(&dir, later);
    assert!(!file.exists(), "it stays for good: {}", file.display());
    cx.update(|_, cx| {
        let ws = view.read(cx);
        let (id, pane) = ws.panes.iter().find(|(id, _)| ![1, 2].contains(*id)).expect("no pane");
        assert_eq!(pane.launch.account.as_deref(), Some("s"));
        assert_eq!(pane.launch.start_command.as_deref(), Some("codex"), "a restart says it again");
        assert_eq!(ws.active, *id, "it is not in front");
        assert_eq!(ws.pane_label(*id, cx), "fix \u{2192}");
    });
}

/// WHEN a conversation goes on in a chat THEN the chat hears all of it as its first message, and no
/// file is written.
#[gpui::test]
fn a_chat_hears_it_all_at_once(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    let message = json!({"role": "user", "content": "Fix the cart"});
    let line = json!({"type": "user", "uuid": "u", "sessionId": SID, "message": message});
    write(&two.log(&view, None, cx), &format!("{line}\n"));
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.continue_with(1, goes("codex", None, true), window, cx))
    });
    let chat = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let id = ws.panes.keys().copied().find(|id| ![1, 2].contains(id))?;
            ws.chat_in(id, cx).map(|chat| chat.read(cx).first_words().unwrap_or_default())
        })
    };
    until(cx, "the chat", |cx| chat(cx).is_some());
    let told = chat(cx).unwrap();
    assert!(told.starts_with("You take over from Claude Code"), "{told}");
    assert!(told.contains("> Fix the cart"), "{told}");
    assert!(!data.path().join(trunkr_pulse::handoff::HANDOFFS_DIR).exists(), "a file for a chat");
}

/// WHEN an agent hands off to another one by name THEN that one gets it, whatever the letters, and
/// one that is not here is an answer that names those that are.
#[gpui::test]
fn a_hand_off_finds_the_agent_by_its_name(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = installed(cx, &["claude", "codex"]);
    let to = |name: Option<&str>, cx: &mut Cx| {
        cx.update(|_, cx| {
            let goes = view.read(cx).hand_off_to(1, name, cx);
            goes.map(|goes| (goes.def.id, goes.account, goes.chat))
        })
    };
    assert_eq!(to(None, cx), Ok(("claude", None, false)));
    assert_eq!(to(Some("codex"), cx), Ok(("codex", None, false)));
    assert_eq!(to(Some("Claude code"), cx), Ok(("claude", None, false)));
    let none = to(Some("Gemini"), cx).unwrap_err();
    assert!(none.ends_with("Installed: Claude Code, Codex."), "{none}");
}

/// WHEN the menu of an agent's pane opens THEN the two ways to take its conversation elsewhere stand
/// next to each other: under another account, whose name now is on the right, and with another agent.
#[gpui::test]
fn the_two_ways_stand_together(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = installed(cx, &["claude"]);
    let rows = cx.update(|_, cx| {
        let at = gpui::point(gpui::px(0.0), gpui::px(0.0));
        view.update(cx, |ws, cx| ws.header_menu_items(1, at, cx))
    });
    let label = |item: &MenuItem| match item {
        MenuItem::Item { label, right, .. } | MenuItem::Submenu { label, right, .. } => {
            Some((label.to_string(), right.clone().unwrap_or_default().to_string()))
        }
        _ => None,
    };
    let rows: Vec<_> = rows.iter().filter_map(label).collect();
    let at = rows.iter().position(|(label, _)| label == "Switch account").expect("no such row");
    assert_eq!(rows[at].1, OWN_LOGIN);
    assert_eq!(rows[at + 1].0, CONTINUE);
}

/// WHEN one of the two is run by its name THEN its list opens off the pane with the keyboard; a
/// plain shell has neither.
#[gpui::test]
fn both_open_by_name(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = installed(cx, &["claude", "codex"]);
    let opens = |action: &dyn gpui::Action, cx: &mut Cx| {
        cx.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
        cx.run_until_parked();
        let open = cx.update(|_, cx| view.read(cx).overlay.read(cx).open_menu_id().is_some());
        cx.simulate_keystrokes("escape");
        open
    };
    for pane in [1, 2] {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(pane, window, cx)));
        cx.run_until_parked();
        let agent = pane == 1;
        assert_eq!(opens(&crate::workspace::ContinueWith, cx), agent, "continue in {pane}");
        assert_eq!(opens(&crate::workspace::SwitchAccount, cx), agent, "account in {pane}");
    }
}

/// Agent status is on, and pane 1's Claude Code, at work, is asked for a summary for Codex.
fn asks_for_a_summary(view: &Entity<Workspace>, data: &Path, cx: &mut Cx) {
    cx.update(|window, cx| {
        cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true})));
        crate::agents::remember_plans(cx);
        view.update(cx, |ws, cx| {
            ws.launcher.set_queues(data.join("home"), "key");
            let works =
                PulseInfo { status: Status::Working, key: Some(Key::Thinking), ..claude_in(SID) };
            ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(works, cx));
            ws.continue_with(1, goes("codex", None, false), window, cx);
        });
    });
    tick(cx);
    let hint = cx.update(|_, cx| view.read(cx).handoff_hint(1));
    assert_eq!(hint.as_deref(), Some("Waits for the agent"));
}

fn tick(cx: &mut Cx) {
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(TICK_MS));
    cx.run_until_parked();
}

/// The app ends and starts again: what is known of a hand over is what the disk has, and pane 1's
/// agent rests.
fn starts_again(view: &Entity<Workspace>, cx: &mut Cx) {
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.handoffs.clear();
            ws.handoff_offers.clear();
            let rests = PulseInfo { key: Some(Key::Ready), ..claude_in(SID) };
            ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(rests, cx));
        });
        crate::agents::remember_plans(cx);
    });
    tick(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume_handoffs(window, cx)));
    tick(cx);
}

fn on_their_way(cx: &mut Cx) -> Vec<trunkr_pulse::handoff::HandOver> {
    cx.update(|_, cx| crate::agents::hand_overs(cx).to_vec())
}

/// The summary is there, and was a minute ago.
fn is_written(data: &Path, cx: &mut Cx) {
    let brief = data.join(trunkr_pulse::handoff::HANDOFFS_DIR).join(&on_their_way(cx)[0].brief);
    std::fs::write(&brief, "Goal: the cart").unwrap();
    let file = std::fs::File::options().write(true).open(&brief).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60)).unwrap();
}

/// What was started, once something was.
fn started(two: &Two, cx: &mut Cx) -> Vec<String> {
    until(cx, "the other agent's start", |_| !two.starts.lock().unwrap().is_empty());
    let starts = std::mem::take(&mut *two.starts.lock().unwrap());
    starts.into_iter().map(|start| start.lines.last().unwrap().clone()).collect()
}

/// WHEN the app ends while an agent writes the summary for another one THEN that one goes on after the
/// start, with the summary, once: the pane in front stays, and a message says so.
#[gpui::test]
fn a_hand_over_goes_on_after_a_restart(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    asks_for_a_summary(&view, data.path(), cx);
    is_written(data.path(), cx);
    // As it ends the next run gets it, not this one.
    cx.update(|_, cx| view.update(cx, |ws, _| ws.quit.under_way = true));
    tick(cx);
    assert_eq!((on_their_way(cx).len(), two.starts.lock().unwrap().len()), (1, 0));
    cx.update(|_, cx| view.update(cx, |ws, _| ws.quit.under_way = false));

    starts_again(&view, cx);
    let lines = started(&two, cx);
    assert!(lines[0].starts_with("codex \"Read the handoff brief at "), "{lines:?}");
    assert_eq!(lines.len(), 1);
    assert_eq!(on_their_way(cx), []);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert_eq!((ws.active, ws.handoff_hint(1)), (1, None));
        assert_eq!(ws.messages()[0].1, "Codex goes on here");
        let root = ws.launcher.queue_root().unwrap();
        assert!(trunkr_pulse::queue::list(&root, &layout::leaf_id(1)).is_empty(), "asked again");
    });
    starts_again(&view, cx);
    tick(cx);
    assert!(two.starts.lock().unwrap().is_empty(), "it started twice");
}

/// WHEN no summary comes any more after the restart THEN the other agent reads the end of the
/// conversation, and still takes no pane from in front of the user.
#[gpui::test]
fn after_a_restart_without_a_summary_it_reads_the_conversation(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    let message = json!({"role": "user", "content": "Fix the cart"});
    let line = json!({"type": "user", "uuid": "u", "sessionId": SID, "message": message});
    write(&two.log(&view, None, cx), &format!("{line}\n"));
    asks_for_a_summary(&view, data.path(), cx);
    // It met its limit meanwhile: nobody writes.
    let limit = Some(Some(trunkr_core::clock::epoch_now_ms() + 3_600_000));
    view.update(cx, |ws, _| ws.handoffs.clear());
    view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().limit.wait_at(limit));
    starts_again(&view, cx);
    let lines = started(&two, cx);
    assert!(lines[0].starts_with("codex \"You take over from Claude Code, "), "{lines:?}");
    assert_eq!((lines.len(), on_their_way(cx).len()), (1, 0));
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert_eq!((ws.active, ws.messages()[0].1.as_str()), (1, "Codex goes on here"));
    });
}

/// WHEN the conversation is in no pane any more after the restart, as its pane began another one, THEN
/// nobody goes on for it, then or later.
#[gpui::test]
fn nobody_goes_on_for_a_conversation_that_is_gone(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    asks_for_a_summary(&view, data.path(), cx);
    is_written(data.path(), cx);
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.handoffs.clear();
            let other = Thread::new(Agent::Claude, "0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92");
            ws.set_conversation(1, other, None, cx);
        });
    });
    cx.update(|window, cx| {
        crate::agents::remember_plans(cx);
        view.update(cx, |ws, cx| ws.resume_handoffs(window, cx));
    });
    tick(cx);
    tick(cx);
    assert!(two.starts.lock().unwrap().is_empty() && on_their_way(cx).is_empty());
    cx.update(|_, cx| assert!(view.read(cx).messages().is_empty()));

    // The same where its pane closes while the summary is written.
    asks_for_a_summary(&view, data.path(), cx);
    assert_eq!(on_their_way(cx).len(), 1);
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.forget_handoff(1, cx)));
    assert_eq!(on_their_way(cx), []);
}

/// WHEN agents rest after a restart THEN a message about the pane offers what was under way: its button
/// goes on, its × is the end of it, also for the next start.
#[gpui::test]
fn where_agents_rest_a_hand_over_is_offered(cx: &mut TestAppContext) {
    use crate::workspace::{messages::tests::a_moment, pulse::tests::click_on};
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    asks_for_a_summary(&view, data.path(), cx);
    is_written(data.path(), cx);
    cx.update(|_, cx| {
        crate::config::set_setting(cx, trunkr_pulse::come_back::GO_ON_KEY, json!("ask"))
    });
    let offered = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).messages());
    let offer = [("fix".to_owned(), "Codex has not taken over yet".to_owned())];
    starts_again(&view, cx);
    assert_eq!(offered(cx), offer);
    assert_eq!((on_their_way(cx).len(), two.starts.lock().unwrap().len()), (1, 0));
    // Not answered it is there after the next start too.
    starts_again(&view, cx);
    assert_eq!(offered(cx), offer);
    std::thread::sleep(trunkr_ui::GUARD);
    a_moment(cx);
    let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no offer");
    click_on(format!("button:message-action-{id}").leak(), cx);
    tick(cx);
    let lines = started(&two, cx);
    assert!(lines[0].starts_with("codex \"Read the handoff brief at "), "{lines:?}");
    assert_eq!((lines.len(), on_their_way(cx).len()), (1, 0));

    asks_for_a_summary(&view, data.path(), cx);
    starts_again(&view, cx);
    assert!(offered(cx).contains(&offer[0]));
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.offer_put_away("hand-over", cx)));
    assert_eq!(on_their_way(cx), []);
    starts_again(&view, cx);
    tick(cx);
    assert!(two.starts.lock().unwrap().is_empty());
}

/// The offer of [`starts_again`], or none.
fn offers(view: &Entity<Workspace>, cx: &mut Cx) -> usize {
    let said = cx.update(|_, cx| view.read(cx).messages());
    said.iter().filter(|(_, line)| line == "Codex has not taken over yet").count()
}

/// WHEN the user looks at the pane of an offer, its agent starts there, or the bell opens THEN the offer
/// still stands, as nothing else has its button; a click on it goes to the pane. It ends with that.
#[gpui::test]
fn an_offer_waits_for_its_answer(cx: &mut TestAppContext) {
    use crate::workspace::{messages::tests::a_moment, pulse::tests::click_on};
    let (view, cx, _two, data) = installed(cx, &["claude", "codex"]);
    asks_for_a_summary(&view, data.path(), cx);
    cx.update(|_, cx| {
        crate::config::set_setting(cx, trunkr_pulse::come_back::GO_ON_KEY, json!("ask"))
    });
    starts_again(&view, cx);
    let look = |id: PaneId, cx: &mut Cx| {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(id, window, cx)));
        cx.run_until_parked();
    };
    look(2, cx);
    assert_eq!(offers(&view, cx), 1);
    look(1, cx);
    assert_eq!(offers(&view, cx), 1, "a look at the pane took it");
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.messages_over(1, cx)));
    assert_eq!(offers(&view, cx), 1, "the start of its agent took it");
    click_on("tool-bell", cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(offers(&view, cx), 1, "the bell took it");

    look(2, cx);
    std::thread::sleep(trunkr_ui::GUARD);
    a_moment(cx);
    click_on("message-0", cx);
    assert_eq!(cx.update(|_, cx| view.read(cx).active), 1, "it does not lead there");
    assert_eq!((offers(&view, cx), on_their_way(cx).len()), (1, 1));
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.forget_handoff(1, cx)));
    assert_eq!((offers(&view, cx), on_their_way(cx).len()), (0, 0));
}

const OTHER: &str = "0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

/// The user said `text` in conversation `sid`.
fn talk(view: &Entity<Workspace>, two: &Two, sid: &str, text: &str, cx: &mut Cx) {
    let message = json!({"role": "user", "content": text});
    let line = json!({"type": "user", "uuid": "u", "sessionId": sid, "message": message});
    let file = two.log(view, None, cx).with_file_name(format!("{sid}.jsonl"));
    write(&file, &format!("{line}\n"));
}

/// What the agent that took over can read, all of it.
fn told(data: &Path) -> String {
    let dir = std::fs::read_dir(data.join(trunkr_pulse::handoff::HANDOFFS_DIR)).unwrap();
    dir.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect()
}

/// The app starts again, and pane 1's agent is not in its terminal: nothing is known but which
/// conversation waits there, and with `rests` that the agent does too.
fn starts_without_it(view: &Entity<Workspace>, two: &Two, rests: bool, cx: &mut Cx) {
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.handoffs.clear();
            let launch = ws.panes[&1].launch.clone();
            ws.start_pane(1, launch, window, cx);
        });
    });
    tick(cx);
    until(cx, "the pane's start", |cx| cx.update(|_, cx| view.read(cx).is_live(1)));
    two.starts.lock().unwrap().clear();
    cx.update(|window, cx| {
        crate::agents::remember_plans(cx);
        view.update(cx, |ws, cx| {
            let pane = ws.panes.get_mut(&1).unwrap();
            pane.by_line = find("claude");
            pane.agent.remembered = None;
            pane.agent.waits = Thread::new(Agent::Claude, SID);
            assert!(ws.pulse_of(1, cx).is_none(), "it spoke");
            if let Some(thread) = Thread::new(Agent::Claude, SID).filter(|_| rests) {
                ws.waits_since(1, thread, trunkr_pulse::come_back::Why::Offline);
            }
            ws.resume_handoffs(window, cx);
        });
    });
}

/// WHEN the agent rests after the restart, its terminal empty, THEN nobody waits for a summary: the
/// other one goes on at once, and reads the conversation that waits there.
#[gpui::test]
fn one_that_rests_after_a_restart_writes_no_summary(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    talk(&view, &two, SID, "Fix the cart", cx);
    asks_for_a_summary(&view, data.path(), cx);
    starts_without_it(&view, &two, true, cx);
    (0..3).for_each(|_| tick(cx));
    let lines = started(&two, cx);
    assert!(lines[0].starts_with("codex \"You take over from Claude Code, "), "{lines:?}");
    assert!(told(data.path()).contains("> Fix the cart"), "{}", told(data.path()));
    assert_eq!((lines.len(), on_their_way(cx).len()), (1, 0));
}

/// The same where its agent does not come up, once it had the time to.
#[gpui::test]
fn one_that_does_not_come_up_writes_no_summary(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    talk(&view, &two, SID, "Fix the cart", cx);
    asks_for_a_summary(&view, data.path(), cx);
    starts_without_it(&view, &two, false, cx);
    (0..20).for_each(|_| tick(cx));
    assert!(two.starts.lock().unwrap().is_empty(), "it may still come up");
    (0..15).for_each(|_| tick(cx));
    assert_eq!(started(&two, cx).len(), 1);
    assert!(told(data.path()).contains("> Fix the cart"), "{}", told(data.path()));
}

/// WHEN the pane is in another conversation by the time that no summary comes THEN the other agent reads
/// the one it was to go on with; and where nothing is known of that any more nobody starts, and a
/// message says so.
#[gpui::test]
fn it_goes_on_with_the_conversation_that_was_meant(cx: &mut TestAppContext) {
    let (view, cx, two, data) = installed(cx, &["claude", "codex"]);
    talk(&view, &two, SID, "Fix the cart", cx);
    talk(&view, &two, OTHER, "Sing a song", cx);
    let another = |cx: &mut Cx| {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.set_conversation(1, Thread::new(Agent::Claude, OTHER), None, cx);
                ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(None));
            })
        });
        (0..3).for_each(|_| tick(cx));
    };
    asks_for_a_summary(&view, data.path(), cx);
    another(cx);
    assert_eq!(started(&two, cx).len(), 1);
    let read = told(data.path());
    assert!(read.contains("> Fix the cart") && !read.contains("Sing a song"), "{read}");

    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(None);
            ws.set_conversation(1, Thread::new(Agent::Claude, SID), None, cx);
            ws.activate(1, window, cx);
        })
    });
    std::fs::remove_file(two.log(&view, None, cx)).unwrap();
    asks_for_a_summary(&view, data.path(), cx);
    another(cx);
    let gone = "Not continued: the conversation is gone";
    until(cx, "the message", |cx| {
        let said = cx.update(|_, cx| view.read(cx).messages());
        said.iter().any(|(_, line)| line == gone)
    });
    assert!(two.starts.lock().unwrap().is_empty() && on_their_way(cx).is_empty());
}

/// WHEN the other agent cannot open after a restart THEN a message says why, not a word that is gone
/// before the user looks.
#[gpui::test]
fn what_cannot_open_after_a_restart_is_said(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = installed(cx, &["claude", "codex"]);
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let (to, said) = (goes("codex", None, false), "Fix the cart".to_owned());
            ws.goes_on_after(99, to, "Claude Code", said, Some("done".into()), window, cx);
            assert_eq!(ws.messages()[0].1, "Not continued: the pane is not in a tab");
        })
    });
}
