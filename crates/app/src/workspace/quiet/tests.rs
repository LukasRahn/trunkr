use gpui::{Entity, TestAppContext, VisualTestContext, point, px};
use trunkr_pulse::PulseInfo;
use trunkr_pulse::quiet::{AFTER_MS, Seen};

use super::super::pulse::tests::{click_on, draw, set_info, set_status, setup};
use super::super::send::tests as send;
use super::*;

type Cx = VisualTestContext;

/// Pane 1's agent runs `command`; when it said so.
fn runs(view: &Entity<Workspace>, command: &str, cx: &mut Cx) -> u64 {
    let info = PulseInfo {
        status: Status::Working,
        key: Some(Key::Shell),
        detail: Some(command.into()),
        ..PulseInfo::default()
    };
    set_info(view, 1, info, cx);
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| ws.sweep_quiet(cx));
        view.read(cx).panes[&1].view.read(cx).status_at()
    })
}

/// A look `ago` before now saw one program that has used `used`.
fn look(view: &Entity<Workspace>, began: u64, ago: u64, used: u64, cx: &mut Cx) {
    let seen = Programs { own: vec![Seen { pid: 0, start: 0, used }], lost: Vec::new() };
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.looked_at_command(1, began, epoch_now_ms() - ago, Some(&seen), cx)
        })
    });
    draw(cx);
}

fn quiet(view: &Entity<Workspace>, cx: &mut Cx) -> Option<String> {
    cx.update(|_, cx| {
        let ws = view.read(cx);
        ws.quiet_of(1, cx).map(|(ms, command)| quiet::line(ms, command))
    })
}

fn rows(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<String> {
    let items = cx.update(|_, cx| {
        view.update(cx, |ws, cx| ws.header_menu_items(1, point(px(0.0), px(0.0)), cx))
    });
    let label = |item: &MenuItem| match item {
        MenuItem::Item { label, .. } => Some(label.to_string()),
        _ => None,
    };
    let ours = ["End the command", "Stop and go on"];
    items.iter().filter_map(label).filter(|label| ours.contains(&label.as_str())).collect()
}

/// WHEN nothing of the command an agent waits for has moved for 5 minutes THEN its pane says so, with
/// the ways on in its menu; the least work of it, or the agent's next step, ends that.
#[gpui::test]
fn a_quiet_command_shows_with_its_ways_on(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    let began = runs(&view, "npm test", cx);
    look(&view, began, AFTER_MS, 5, cx);
    assert_eq!(quiet(&view, cx).as_deref(), Some("quiet for 5 min: npm test"));
    look(&view, began, 0, 5, cx);
    assert_eq!(quiet(&view, cx).as_deref(), Some("quiet for 5 min: npm test"));
    assert_eq!(rows(&view, cx), ["End the command", "Stop and go on"]);
    let row = cx.debug_bounds("pane-row-1").expect("no row").center();
    cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
    draw(cx);
    assert!(cx.debug_bounds("pane-row-quiet-1").is_some(), "its row has no button for them");
    let tip = cx.update(|_, cx| view.read(cx).pane_doing(1, cx));
    assert_eq!(tip.as_deref(), Some("quiet for 5 min: npm test"));
    // No mark says it, so the name makes room.
    let narrowest = trunkr_core::sidebar::SIDEBAR_MIN_WIDTH;
    cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.dragged = Some(narrowest)));
    cx.simulate_mouse_move(point(px(0.0), px(0.0)), None, gpui::Modifiers::none());
    draw(cx);
    let [row, age] = ["pane-row-1", "pane-row-age-1"].map(|what| cx.debug_bounds(what).unwrap());
    assert!(age.top() < row.bottom() && age.right() < row.right(), "{row:?} {age:?}");
    look(&view, began, 0, 9, cx);
    assert_eq!(quiet(&view, cx), None, "it works again");
    look(&view, began, AFTER_MS, 5, cx);
    assert!(quiet(&view, cx).is_some());
    set_status(&view, 1, Status::Working, cx);
    assert_eq!(quiet(&view, cx), None, "the agent went on");
    assert!(rows(&view, cx).is_empty());
    let row = cx.debug_bounds("pane-row-1").expect("no row").center();
    cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
    draw(cx);
    assert!(cx.debug_bounds("pane-row-close-1").is_some());
    assert!(cx.debug_bounds("pane-row-quiet-1").is_none());
}

/// WHEN the row its pane is in is folded THEN that says it too, whichever of its panes it is.
#[gpui::test]
fn a_folded_row_says_it(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    let began = runs(&view, "npm test", cx);
    look(&view, began, AFTER_MS, 5, cx);
    assert!(cx.debug_bounds("pane-row-age-1").is_some(), "its own row does not");
    click_on("other-tabs-fold", cx);
    draw(cx);
    assert!(cx.debug_bounds("pane-chip-1").is_some(), "it is not folded");
    assert!(cx.debug_bounds("pane-row-age-1").is_some());
}

/// WHEN a command waits on purpose THEN nobody says that it is quiet.
#[gpui::test]
fn one_that_waits_on_purpose_is_left_alone(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 1);
    // Nor of one that says only how it begins.
    for command in ["sleep 900", "npm run build && node scripts/che\u{2026}"] {
        let began = runs(&view, command, cx);
        look(&view, began, AFTER_MS, 5, cx);
        assert_eq!(quiet(&view, cx), None, "{command}");
    }
}

/// WHEN the user stops the turn of an agent whose command is quiet THEN it gets an Esc and a word to
/// go on; with words of the user's in its prompt it gets the Esc alone.
#[gpui::test]
fn stopped_it_goes_on_unless_the_users_words_wait(cx: &mut TestAppContext) {
    let (view, cx) = send::setup(cx);
    let stop = |draft: bool, cx: &mut Cx| {
        let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
        cx.update(|_, cx| pane.read(cx).feed_output(send::CLAUDE.as_bytes()));
        let began = runs(&view, "npm test", cx);
        look(&view, began, AFTER_MS, 5, cx);
        cx.update(|window, cx| {
            pane.read(cx).set_draft(draft);
            pane.read(cx).take_sent();
            view.update(cx, |ws, cx| ws.stop_and_go_on(1, window, cx));
        });
        for _ in 0..4 {
            cx.executor().advance_clock(LOOK_AT_REST);
            cx.run_until_parked();
        }
        cx.update(|_, cx| pane.read(cx).take_sent())
    };
    assert_eq!(stop(false, cx), "\x1bContinue\r");
    assert_eq!(stop(true, cx), "\x1b");
    let said = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_flash());
    assert_eq!(said.as_deref(), Some("Stopped. Your own words wait in its prompt"));
}
