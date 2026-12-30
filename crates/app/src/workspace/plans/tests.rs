use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;
use trunkr_core::names::PULSE_DIR;

use super::super::failover::tests::{Two, setup};
use super::super::pulse::tests::{click_on, draw};
use super::*;

type Cx = VisualTestContext;
const HOUR: u64 = 3_600_000;

/// Somebody is signed in to Claude Code's account `id` (`""`: its own login), which used `pct` of
/// its five hours, two of which are over.
fn used(view: &Entity<Workspace>, two: &Two, id: &str, pct: u8, cx: &mut Cx) {
    let side = Some(id).filter(|id| !id.is_empty());
    let side = cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, side).unwrap());
    let dir = side.folder;
    std::fs::create_dir_all(dir.join(PULSE_DIR)).unwrap();
    let account = json!({"emailAddress": format!("me{id}@example.test")});
    let login = json!({"oauthAccount": account, "claudeAiOauth": {"accessToken": "t"}});
    let file = match id {
        "" => two.tmp.path().join("home").join(".claude.json"),
        _ => dir.join(".claude.json"),
    };
    std::fs::write(file, login.to_string()).unwrap();
    let now = epoch_now_ms();
    let resets = chrono::DateTime::from_timestamp_millis((now + 3 * HOUR) as i64).unwrap();
    let limit = json!({"k": "five_hour", "u": pct, "r": resets.to_rfc3339()});
    let usage = json!({"at": now, "lim": [limit]}).to_string();
    std::fs::write(dir.join(PULSE_DIR).join("usage-cache.json"), usage).unwrap();
}

fn look(view: &Entity<Workspace>, cx: &mut Cx) {
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.look_at_plans(cx)));
    cx.run_until_parked();
    draw(cx);
}

fn is_open(view: &Entity<Workspace>, cx: &mut Cx) -> bool {
    cx.update(|_, cx| view.read(cx).plans.open.is_some())
}

/// WHEN something is known of an account's plan THEN the ring is at the sidebar's foot, and its card
/// has every account that is signed in; Esc, a click beside it and the ring itself close it.
#[gpui::test]
fn the_ring_opens_the_plans_of_all_accounts(cx: &mut TestAppContext) {
    let (view, cx, two) = setup(cx);
    draw(cx);
    assert!(cx.debug_bounds("plans-ring").is_none(), "nothing is known yet");
    used(&view, &two, "", 100, cx);
    used(&view, &two, "w", 50, cx);
    look(&view, cx);
    let rows = cx.update(|_, cx| view.read(cx).plan_rows(epoch_now_ms(), cx)).unwrap();
    let said: Vec<_> = rows.iter().map(|row| (row.name.as_str(), row.full.is_some())).collect();
    assert_eq!(said, [(trunkr_core::own_login::OWN_LOGIN, true), ("Work", false)]);
    assert_eq!(rows[0].pace, None, "it is full, which its line says");
    assert!(matches!(rows[1].pace, Some(Pace::Ends { week: false, .. })), "{:?}", rows[1].pace);
    assert_eq!(rows[1].meters.len(), 1);
    click_on("plans-ring", cx);
    draw(cx);
    assert!(is_open(&view, cx) && cx.debug_bounds("plans-card").is_some());
    assert!(cx.debug_bounds("plan-w").is_some() && cx.debug_bounds("plan-claude:system").is_some());
    assert!(cx.debug_bounds("plan-p").is_none(), "nobody is signed in there");
    cx.simulate_keystrokes("escape");
    assert!(!is_open(&view, cx));
    cx.update(|window, cx| assert!(view.read(cx).focus.contains_focused(window, cx)));
    click_on("plans-ring", cx);
    click_on("plans-ring", cx);
    assert!(!is_open(&view, cx), "the ring closes it too");
    click_on("plans-ring", cx);
    draw(cx);
    let card = cx.debug_bounds("plans-card").unwrap();
    cx.simulate_click(card.origin - point(px(-30.0), px(40.0)), Modifiers::default());
    assert!(!is_open(&view, cx), "a click beside it");
}

/// Ctrl+K opens it where there is no ring, and says that nobody has a plan here.
#[gpui::test]
fn it_opens_without_a_ring_too(cx: &mut TestAppContext) {
    let (view, cx, _two) = setup(cx);
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.show_plans(&super::super::ShowPlans, window, cx))
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("plans-card").is_some());
    let reads = cx.update(|_, cx| view.read(cx).plans.open.as_ref().map(|open| open.reads));
    assert_eq!(reads, Some(0), "nothing is waited for");
}
