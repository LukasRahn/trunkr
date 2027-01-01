//! A link's target in a tooltip while the pointer is on the link (#510): its label can say
//! anything, the tooltip says where a click goes.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Context, ElementId, Entity, Modifiers, StyledText, TestAppContext, VisualTestContext, Window,
    div, point, prelude::*, px,
};
use trunkr_core::timers::TooltipClock;
use trunkr_ui::{OverlayHost, link_text, window_root};

/// "plain text " (bytes 0 to 11), the link "the login page" (11 to 25), " more", in 10 px type:
/// on gpui's test platform a character is 6 px wide, so the link runs from 66 to 150 px.
struct Root {
    overlay: Entity<OverlayHost>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = StyledText::new("plain text the login page more");
        let links = vec![(11..25, Some("https://evil.example/login".into()))];
        let line = link_text("md", text, links, |_, _, _| {});
        window_root(div().text_size(px(10.0)).child(line), &self.overlay)
    }
}

/// What the platform does when the window asked for a frame: the next-frame callbacks first,
/// then a draw, if they changed anything.
fn next_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn hover(x: f32, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(point(px(x), px(5.0)), None, Modifiers::none());
    cx.run_until_parked();
    next_frame(cx);
}

/// The tooltip's delay: its clock is the real one (`mono_ms`), its timer the test executor's.
fn wait_for_tip(cx: &mut VisualTestContext) {
    let delay = Duration::from_millis(TooltipClock::DELAY_MS + 20);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    next_frame(cx);
}

#[gpui::test]
fn a_links_target_shows_in_its_tooltip(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
    let (root, cx) =
        cx.add_window_view(|window, cx| Root { overlay: OverlayHost::install(window, cx) });
    cx.update(|window, _| window.activate_window());
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }
    let owner = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| root.read(cx).overlay.read(cx).tip_owner().cloned())
    };
    // On the plain words: nothing to show.
    hover(20.0, cx);
    hover(26.0, cx);
    wait_for_tip(cx);
    assert_eq!(owner(cx), None, "a tooltip over plain words");
    // On the link: the first move finds it, the next one is its tooltip's.
    hover(100.0, cx);
    hover(106.0, cx);
    wait_for_tip(cx);
    let tip = ElementId::NamedChild(Arc::new("md".into()), "tip-0".into());
    assert_eq!(owner(cx), Some(tip), "the link's target did not show");
    // Off it again: gone.
    hover(20.0, cx);
    next_frame(cx);
    next_frame(cx);
    assert_eq!(owner(cx), None, "the tooltip stayed off the link");
}

/// WHEN a text wraps at a shortcut THEN that goes to the next line whole: half of one reads as
/// another.
#[gpui::test]
fn a_shortcut_is_never_broken_in_two(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let text = "Press Ctrl+Shift+F here";
        let run = window.text_style().to_run(text.len());
        // Room for 14 characters, which ends within it.
        let room = Some(px(14.0 * 6.0));
        let lines = window.text_system().shape_text(text.into(), px(10.0), &[run], room, None);
        let lines = lines.unwrap();
        let breaks: Vec<_> = lines[0].wrap_boundaries().iter().map(|b| b.glyph_ix).collect();
        assert_eq!(breaks, ["Press ".len(), "Press Ctrl+Shift+F ".len()]);
    });
}
