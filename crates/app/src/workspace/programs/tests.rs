use gpui::{Entity, TestAppContext};
use trunkr_core::agents::find;

use super::*;
use crate::workspace::failover::tests::{Cx, SID, runs, setup, until, write};

const TWO: &str = "0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

/// Pane `pane`'s Claude Code says `status`.
fn says(view: &Entity<Workspace>, pane: PaneId, status: Status, sid: &str, cx: &mut Cx) {
    let info = PulseInfo { status, sid: Some(sid.into()), ..PulseInfo::default() };
    cx.update(|_, cx| {
        let view = view.read(cx).panes[&pane].view.clone();
        view.update(cx, |view, cx| view.set_status(info, cx));
    });
    cx.run_until_parked();
}

fn installed(version: &str, cx: &mut Cx) {
    cx.update(|_, cx| programs::say("claude", version, None, cx));
}

/// Pane 1's agent runs `runs`.
fn runs_as(view: &Entity<Workspace>, runs: Runs, cx: &mut Cx) {
    cx.update(|_, cx| {
        view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().agent.runs = runs);
    })
}

/// The panes that run an older Claude Code, and those of them at rest.
fn older(view: &Entity<Workspace>, cx: &mut Cx) -> (Vec<PaneId>, Vec<PaneId>) {
    cx.update(|_, cx| {
        let ws = view.read(cx);
        (ws.older_agents("claude", cx), ws.older_at_rest("claude", cx))
    })
}

/// WHEN a newer agent is installed THEN the panes that run the one before count as older, and their
/// restart starts those at rest again, with their conversation, on the new one.
#[gpui::test]
fn a_restart_brings_the_agents_at_rest_up_to_date(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    write(&two.log(&view, None, cx), "{}\n");
    installed("2.1.300", cx);
    // It spoke before anybody knew a version.
    runs_as(&view, Runs::New, cx);
    says(&view, 1, Status::Done, SID, cx);
    says(&view, 2, Status::Working, TWO, cx);
    assert_eq!(older(&view, cx), (vec![], vec![]), "both are the one installed");
    installed("2.1.310", cx);
    assert_eq!(older(&view, cx), (vec![1, 2], vec![1]));
    let row = cx.update(|_, cx| {
        view.update(cx, |ws, cx| ws.older_items(&[find("claude").unwrap()], cx).pop())
    });
    let Some(MenuItem::Item { label, right, .. }) = row else { panic!("no row") };
    assert_eq!(label.as_ref(), "Restart 1 idle agent");
    assert_eq!(right.as_deref(), Some("Claude Code 2.1.310"));
    let before = cx.update(|_, cx| view.read(cx).panes[&2].view.entity_id());
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.restart_older("claude", window, cx));
    });
    until(cx, "the pane's start", |cx| runs(&view, 1, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert!(format!("{start:?}").contains(SID), "without its conversation: {start:?}");
    assert_eq!(cx.update(|_, cx| view.read(cx).panes[&2].view.entity_id()), before, "it works");
    says(&view, 1, Status::Done, SID, cx);
    assert_eq!(older(&view, cx), (vec![2], vec![]), "the new one is up to date");
}

/// WHEN the terminal of an agent ran on while the app was closed THEN its version is the one the
/// session has; without one nobody says that it is old.
#[gpui::test]
fn a_kept_agent_has_the_version_it_started_with(cx: &mut TestAppContext) {
    let (view, cx, _two) = setup(cx);
    installed("2.1.310", cx);
    runs_as(&view, Runs::kept(None), cx);
    says(&view, 1, Status::Done, SID, cx);
    assert!(older(&view, cx).0.is_empty(), "nobody knows");
    runs_as(&view, Runs::kept(Version::parse("2.1.300")), cx);
    says(&view, 1, Status::Working, SID, cx);
    assert_eq!(older(&view, cx).0, [1]);
}

/// WHEN the app closes while an agent is at its prompt and has done nothing yet THEN the session has
/// its version all the same.
#[gpui::test]
fn an_agent_at_rest_leaves_its_version(cx: &mut TestAppContext) {
    let (view, cx, _two) = setup(cx);
    let version = Version::parse("2.1.300");
    says(&view, 1, Status::Idle, SID, cx);
    let left = |version, cx: &mut Cx| {
        cx.update(|_, cx| view.read(cx).panes[&1].pulse.leaves(version).map(|left| left.version))
    };
    assert_eq!((left(None, cx), left(version, cx)), (None, Some(version)));
}

#[test]
fn the_tip_says_who_is_left_alone() {
    let claude = find("claude").unwrap();
    let here = Version::parse("2.1.310").unwrap();
    let goes_on = "A restarted one goes on with its conversation";
    assert_eq!(
        tip(claude, here, 1, 1),
        format!("1 agent runs Claude Code from before 2.1.310\n{goes_on}")
    );
    let several = tip(claude, here, 5, 4);
    assert!(several.starts_with("5 agents run Claude Code from before 2.1.310"), "{several}");
    assert!(several.ends_with("1 more is busy and is left alone"), "{several}");
}
