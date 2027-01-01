use gpui::{Entity, TestAppContext, VisualTestContext, point, px};
use trunkr_pulse::Status;

use super::super::pulse::tests::{activate_window, ask_approval, draw, set_status, waited};
use super::*;

type Cx = VisualTestContext;

/// Panes 1 to `panes`, the agents' status and its messages on.
fn setup(cx: &mut TestAppContext, panes: u64) -> (Entity<Workspace>, &mut Cx) {
    let (view, cx) = super::super::pulse::tests::setup(cx, panes);
    let pulse = serde_json::json!({"enabled": true, "inAppNotifications": true});
    cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings(pulse)));
    activate_window(cx);
    (view, cx)
}

fn put(view: &Entity<Workspace>, id: PaneId, put: Option<Put>, cx: &mut Cx) {
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.set_put(id, put, cx)));
    draw(cx);
}

/// What pane `id` shows, and how many the bell counts.
fn shown(view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) -> (Option<AgentState>, usize) {
    cx.update(|_, cx| {
        let ws = view.read(cx);
        (ws.state_shown(id, cx), ws.needing(mono_ms(), cx).len())
    })
}

fn sweep(view: &Entity<Workspace>, cx: &mut Cx) {
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.sweep_later(window, cx)));
    draw(cx);
}

fn active(view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) {
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(id, window, cx)));
    draw(cx);
}

fn rows(view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) -> Vec<String> {
    let name = |item: &MenuItem| match item {
        MenuItem::Item { label, .. } => Some(label.to_string()),
        MenuItem::Submenu { label, .. } => Some(label.to_string()),
        _ => None,
    };
    let items = cx.update(|_, cx| {
        view.update(cx, |ws, cx| ws.header_menu_items(id, point(px(0.0), px(0.0)), cx))
    });
    let ours = ["Later", "Mark as unread"];
    items.iter().filter_map(name).filter(|name| ours.contains(&name.as_str())).collect()
}

/// WHEN a question is put off THEN its mark and the bell's count go, and once its time has come it is
/// back as it was, and is told once more.
#[gpui::test]
fn a_question_put_off_is_back_at_its_time(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    active(&view, 1, cx);
    ask_approval(&view, 2, cx);
    waited(&view, 2, 20 * 60_000, cx);
    let needs = Some(AgentState::NeedsYou);
    assert_eq!(shown(&view, 2, cx), (needs, 1));
    put(&view, 2, Some(Put::Later(Some(epoch_now_ms() + 60_000))), cx);
    assert_eq!(shown(&view, 2, cx), (None, 0));
    let tip = cx.update(|_, cx| view.read(cx).mark_tip(2, cx));
    assert!(tip.starts_with("Later: until "), "{tip}");
    sweep(&view, cx);
    assert_eq!(shown(&view, 2, cx), (None, 0), "before its time");
    let told = cx.update(|_, cx| view.read(cx).messages().len());
    put(&view, 2, Some(Put::Later(Some(epoch_now_ms()))), cx);
    let rings = cx.update(|_, cx| view.read(cx).bell_rings);
    cx.update(|_, cx| {
        view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.forget_told());
    });
    sweep(&view, cx);
    assert_eq!(shown(&view, 2, cx), (needs, 1));
    let (now, rang) = cx.update(|_, cx| (view.read(cx).messages(), view.read(cx).bell_rings));
    assert_eq!((now.len(), rang), (told + 1, rings + 1), "{now:?}");
    assert_eq!(now.last().unwrap().1, "Still needs you, 20 min");
}

/// WHEN an agent does something new THEN what was put off is over: its next question shows at once.
#[gpui::test]
fn a_new_state_ends_it(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    active(&view, 1, cx);
    ask_approval(&view, 2, cx);
    put(&view, 2, Some(Put::Later(None)), cx);
    // The same said again is no news.
    ask_approval(&view, 2, cx);
    assert_eq!(shown(&view, 2, cx), (None, 0));
    set_status(&view, 2, Status::Working, cx);
    assert_eq!(shown(&view, 2, cx).0, Some(AgentState::Working));
    ask_approval(&view, 2, cx);
    assert_eq!(shown(&view, 2, cx), (Some(AgentState::NeedsYou), 1));
}

/// WHEN one at rest is put off THEN it shows Done at its time, though the user has seen it, until
/// they come to it.
#[gpui::test]
fn one_at_rest_comes_back_as_unread(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    active(&view, 2, cx);
    set_status(&view, 2, Status::Working, cx);
    set_status(&view, 2, Status::Done, cx);
    assert_eq!(shown(&view, 2, cx).0, None, "the user saw it");
    put(&view, 2, Some(Put::Later(Some(epoch_now_ms()))), cx);
    active(&view, 1, cx);
    sweep(&view, cx);
    assert_eq!(shown(&view, 2, cx), (Some(AgentState::Done), 0));
    active(&view, 2, cx);
    assert_eq!(shown(&view, 2, cx).0, None);
}

/// WHEN a pane is marked as unread THEN it shows Done, also while the user is still in it, until they
/// come back to it from elsewhere.
#[gpui::test]
fn unread_stays_until_the_user_comes_back(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    active(&view, 2, cx);
    set_status(&view, 2, Status::Done, cx);
    assert_eq!(rows(&view, 2, cx), ["Later", "Mark as unread"]);
    put(&view, 2, Some(Put::Unread), cx);
    assert_eq!(rows(&view, 2, cx), ["Later"], "it is unread already");
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.pulse_seen(2, cx)));
    assert_eq!(shown(&view, 2, cx).0, Some(AgentState::Done), "a click beside the menu");
    assert_eq!(cx.update(|_, cx| view.read(cx).mark_tip(2, cx)), "Marked as unread");
    active(&view, 1, cx);
    assert_eq!(shown(&view, 2, cx).0, Some(AgentState::Done));
    active(&view, 2, cx);
    assert_eq!(shown(&view, 2, cx).0, None);
}

/// WHEN an agent is quit, or its shell ends, THEN nothing of it is put off or unread any more, and no
/// time comes at which the user hears of the shell that is left.
#[gpui::test]
fn it_goes_with_its_agent(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    active(&view, 1, cx);
    let told = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let at_rest = ws.waiting_for_later().is_empty();
            (ws.panes[&2].pulse.put, at_rest, ws.messages().len(), ws.bell_rings)
        })
    };
    let quit = |ws: &mut Workspace, cx: &mut Context<Workspace>| ws.agent_over(2, cx);
    let ends = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
        let exited = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
        ws.panes[&2].view.clone().update(cx, |view, cx| view.set_status(exited, cx));
    };
    let ways: [&dyn Fn(&mut Workspace, &mut Context<Workspace>); 2] = [&quit, &ends];
    for goes in ways {
        for on in [Put::Later(Some(epoch_now_ms())), Put::Later(None), Put::Unread] {
            set_status(&view, 2, Status::Working, cx);
            set_status(&view, 2, Status::Done, cx);
            put(&view, 2, Some(on), cx);
            let (_, _, said, rang) = told(cx);
            cx.update(|_, cx| view.update(cx, |ws, cx| goes(ws, cx)));
            draw(cx);
            sweep(&view, cx);
            assert_eq!(told(cx), (None, true, said, rang), "{on:?}");
        }
    }
}

/// An agent at work has nothing to be put off, and a shell no agent.
#[gpui::test]
fn only_an_agent_that_waits_or_rests_has_the_rows(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    assert_eq!(rows(&view, 1, cx), Vec::<String>::new());
    set_status(&view, 2, Status::Working, cx);
    assert_eq!(rows(&view, 2, cx), Vec::<String>::new());
    ask_approval(&view, 2, cx);
    assert_eq!(rows(&view, 2, cx), ["Later"]);
    // What was put off says until when, and has the way back.
    put(&view, 2, Some(Put::Later(None)), cx);
    let last = cx.update(|_, cx| {
        view.update(cx, |ws, cx| match ws.later_rows(2, cx).pop() {
            Some(MenuItem::Item { label, .. }) => label.to_string(),
            _ => String::new(),
        })
    });
    assert_eq!(last, "Show it now");
    assert_eq!(
        cx.update(|_, cx| view.read(cx).waiting_for_later()),
        [(2, "until it changes".to_owned())]
    );
}

/// WHEN the app closes THEN what was put on a pane is kept, for one whose agent says nothing at the
/// next start too.
#[gpui::test]
fn it_is_kept_with_the_session(cx: &mut TestAppContext) {
    use super::super::pulse::PanePulse;
    let (view, cx) = setup(cx, 2);
    set_status(&view, 2, Status::Done, cx);
    let later = Some(Put::Later(Some(7)));
    put(&view, 2, later, cx);
    let left = cx.update(|_, cx| view.read(cx).panes[&2].pulse.leaves(None)).expect("nothing kept");
    assert_eq!((left.state, left.put), (AgentState::Done, later));
    let next = PanePulse::after(Some(left));
    assert_eq!(next.put, later);
    // Its agent only says that it is ready, and the app closes again.
    cx.update(|_, cx| view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse = next));
    set_status(&view, 2, Status::Idle, cx);
    let again = cx.update(|_, cx| view.read(cx).panes[&2].pulse.leaves(None)).expect("it went");
    assert_eq!(again.put, later);
}
