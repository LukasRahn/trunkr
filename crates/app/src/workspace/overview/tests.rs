use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use trunkr_core::layout::PaneId;
use trunkr_pulse::{PulseInfo, Status};

use super::super::pulse::tests::{
    ask_approval, click_on, draw, set_info, set_status, setup, waited,
};
use super::*;

type Cx = VisualTestContext;

/// The wall's things may move in this test.
pub(super) struct Flies;
impl gpui::Global for Flies {}

/// A window with the user in pane 1 of four, of which 2 has waited for a minute and 3 for five.
fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx) {
    let (view, cx) = setup(cx, 4);
    cx.simulate_resize(size(px(1400.0), px(900.0)));
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| {
            for (pane, name) in [(1, "server"), (2, "checkout"), (3, "seat map"), (4, "notes")] {
                ws.rename_pane(pane, name, cx);
            }
            ws.activate(1, window, cx);
        });
    });
    ask_approval(&view, 2, cx);
    ask_approval(&view, 3, cx);
    waited(&view, 2, 60_000, cx);
    waited(&view, 3, 5 * 60_000, cx);
    draw(cx);
    (view, cx)
}

fn press(cx: &mut Cx) {
    cx.dispatch_action(ShowOverview);
    draw(cx);
    draw(cx);
}

fn keys(what: &str, cx: &mut Cx) {
    cx.simulate_keystrokes(what);
    draw(cx);
}

/// Whether the wall shows, and which pane is the active one.
fn at(view: &Entity<Workspace>, cx: &mut Cx) -> (bool, PaneId) {
    cx.update(|_, cx| (view.read(cx).on_overview(), view.read(cx).active))
}

/// Whether the active pane's terminal has the keyboard.
fn typed_into(view: &Entity<Workspace>, cx: &mut Cx) -> bool {
    cx.update(|window, cx| {
        let ws = view.read(cx);
        ws.panes[&ws.active].view.read(cx).focus_handle().contains_focused(window, cx)
    })
}

/// The panes that have a tile, in the order they stand in.
fn tiles(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<PaneId> {
    draw(cx);
    let spots = cx.update(|_, cx| view.read(cx).wall().expect("no wall").read(cx).spots());
    let spots = spots.borrow().clone();
    spots.iter().map(|(key, _)| *key).collect()
}

fn chosen(view: &Entity<Workspace>, cx: &mut Cx) -> Option<PaneId> {
    cx.update(|_, cx| view.read(cx).wall().expect("no wall").read(cx).chosen)
}

/// WHEN the key is pressed THEN each pane has a tile, those that need the user in front, the longest
/// wait first, and larger; WHEN Esc or the key is pressed THEN the user is back in their pane.
#[gpui::test]
fn the_key_shows_every_pane_and_leads_back(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    assert_eq!(at(&view, cx), (true, 1));
    assert_eq!(tiles(&view, cx), [3, 2, 1, 4]);
    let wide = |what: &'static str, cx: &mut Cx| cx.debug_bounds(what).unwrap().size.width;
    assert!(wide("overview-tile-3", cx) > wide("overview-tile-1", cx) * 1.2);
    assert_eq!(chosen(&view, cx), Some(1), "where the user came from");
    for back in [true, false] {
        if back {
            keys("escape", cx)
        } else {
            press(cx)
        }
        assert_eq!((at(&view, cx), typed_into(&view, cx)), ((false, 1), true));
        press(cx);
        assert!(at(&view, cx).0);
    }
}

/// WHEN something is typed THEN only the panes it is found on are there and Enter leads into the
/// best one; Esc has all of them again first.
#[gpui::test]
fn typing_finds_a_pane(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    keys("n o t", cx);
    assert_eq!((tiles(&view, cx), chosen(&view, cx)), (vec![4], Some(4)));
    keys("escape", cx);
    assert_eq!(tiles(&view, cx), [3, 2, 1, 4]);
    keys("q q q", cx);
    assert_eq!(tiles(&view, cx), [0; 0]);
    keys("enter", cx);
    assert!(at(&view, cx).0, "there is nothing to go to");
    keys("escape c h e c k enter", cx);
    assert_eq!((at(&view, cx), typed_into(&view, cx)), ((false, 2), true));
}

/// WHEN the arrows or Tab are pressed THEN another tile is the chosen one, and Enter leads there;
/// so does a click, and one beside the tiles goes back.
#[gpui::test]
fn the_keyboard_and_the_pointer_go_in(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    keys("right", cx);
    assert_eq!(chosen(&view, cx), Some(4));
    keys("left left", cx);
    assert_eq!(chosen(&view, cx), Some(2));
    keys("down", cx);
    assert!(matches!(chosen(&view, cx), Some(1 | 4)));
    keys("tab", cx);
    keys("shift-tab enter", cx);
    assert!(!at(&view, cx).0);
    press(cx);
    click_on("overview-tile-3", cx);
    assert_eq!(at(&view, cx), (false, 3));
    press(cx);
    cx.simulate_click(gpui::point(px(6.0), px(880.0)), gpui::Modifiers::none());
    draw(cx);
    assert_eq!(at(&view, cx), (false, 3));
}

/// WHEN the keys that go from pane to pane are pressed THEN they go from tile to tile.
#[gpui::test]
fn the_keys_of_the_panes_go_from_tile_to_tile(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    cx.dispatch_action(crate::workspace::FocusRight);
    assert_eq!((at(&view, cx), chosen(&view, cx)), ((true, 1), Some(4)));
}

/// WHEN a pane is closed there, by its menu or the key, THEN the others stay in view, and closing
/// can be undone.
#[gpui::test]
fn a_pane_is_closed_from_the_wall(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    let tile = cx.debug_bounds("overview-tile-4").unwrap().center();
    cx.simulate_mouse_down(tile, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(tile, gpui::MouseButton::Right, gpui::Modifiers::none());
    draw(cx);
    assert_eq!(chosen(&view, cx), Some(4));
    assert!(cx.update(|_, cx| view.read(cx).overlay.read(cx).menu_open()), "no menu");
    keys("escape", cx);
    assert!(at(&view, cx).0, "the menu's Escape led back");
    // The same by the keyboard.
    cx.dispatch_action(crate::workspace::OpenPaneMenu);
    draw(cx);
    assert!(cx.update(|_, cx| view.read(cx).overlay.read(cx).menu_open()), "no menu by its key");
    assert!(at(&view, cx).0);
    keys("escape", cx);
    cx.dispatch_action(crate::workspace::ClosePane);
    draw(cx);
    // Its question.
    keys("enter", cx);
    cx.executor().advance_clock(std::time::Duration::from_millis(600));
    assert_eq!((at(&view, cx).0, tiles(&view, cx)), (true, vec![3, 2, 1]));
    assert_eq!(cx.update(|_, cx| view.read(cx).messages())[0].0, "Pane closed");
}

/// WHEN the last pane is closed from the wall THEN the window is back: nothing is left to look at.
#[gpui::test]
fn the_wall_goes_with_the_last_pane(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    for left in (0..4).rev() {
        cx.dispatch_action(crate::workspace::ClosePane);
        draw(cx);
        keys("enter", cx);
        cx.executor().advance_clock(std::time::Duration::from_millis(600));
        draw(cx);
        assert_eq!((left, at(&view, cx).0), (left, left > 0));
    }
    press(cx);
    assert!(!at(&view, cx).0, "a wall of nothing");
}

/// WHEN a message comes while the wall shows THEN it is a line in the title bar and hides no tile.
#[gpui::test]
fn a_message_lies_on_no_tile(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    view.update(cx, |ws, cx| ws.say(super::super::Message::news("Synced", "Now"), cx));
    draw(cx);
    draw(cx);
    let at = cx.update(|_, cx| view.read(cx).messages.at.get());
    assert!(!at.is_empty() && at.bottom() <= px(TITLE_BAR_HEIGHT), "{at:?}");
}

/// WHEN the user came from a page THEN Esc leads back to it.
#[gpui::test]
fn it_leads_back_to_the_page(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
    draw(cx);
    press(cx);
    assert!(at(&view, cx).0);
    keys("escape", cx);
    assert!(cx.update(|_, cx| view.read(cx).on_home()), "not back on Home");
    press(cx);
    click_on("overview-tile-4", cx);
    assert_eq!(at(&view, cx), (false, 4));
    assert!(cx.update(|_, cx| view.read(cx).page.is_none()));
}

/// WHEN a pane comes to need the user while the wall shows, or goes, THEN its tile goes in front, or
/// is gone; the last one takes the wall with it.
#[gpui::test]
fn it_follows_what_happens(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    let beat = |cx: &mut Cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(600));
        draw(cx);
    };
    ask_approval(&view, 4, cx);
    beat(cx);
    assert_eq!(tiles(&view, cx), [3, 2, 4, 1]);
    set_status(&view, 3, Status::Working, cx);
    beat(cx);
    assert_eq!(tiles(&view, cx), [2, 4, 1, 3]);
    for (pane, left) in [(1, vec![2, 4, 3]), (2, vec![4, 3]), (3, vec![4])] {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        beat(cx);
        assert_eq!(tiles(&view, cx), left);
        assert!(chosen(&view, cx).is_some());
    }
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(4, window, cx)));
    beat(cx);
    assert!(!at(&view, cx).0, "a wall of nothing");
}

/// WHEN the window steps back THEN it is drawn on its way, and stands still in the end; with nothing
/// to move it is there at once.
#[gpui::test]
fn it_goes_there_as_if_a_camera_did(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    cx.update(|_, cx| cx.set_global(Flies));
    let step = |cx: &mut Cx| {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.update(|window, _| window.is_retouched())
    };
    for goes in [true, false] {
        cx.dispatch_action(ShowOverview);
        assert!(step(cx), "it did not set out");
        assert_eq!(at(&view, cx).0, goes);
        let begun = std::time::Instant::now();
        while step(cx) {
            assert!(begun.elapsed().as_secs() < 5, "it never ends");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    cx.update(|_, cx| {
        let still = trunkr_core::motion::Mode::Off;
        motion::set(cx, trunkr_core::motion::Motion { mode: still, ..Default::default() });
    });
    cx.dispatch_action(ShowOverview);
    assert!(!step(cx) && at(&view, cx).0);
}

/// WHEN there are more panes than the wall has room for THEN it begins with those that need the
/// user, the wheel moves it wherever the pointer is, and the keys lead to what is out of view.
#[gpui::test]
fn a_long_wall_begins_with_those_that_wait(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 30);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(30, window, cx)));
    let top = |cx: &mut Cx| {
        draw(cx);
        cx.debug_bounds("overview-tile-1").unwrap().top()
    };
    // Nobody waits: the user finds themselves.
    press(cx);
    assert_eq!(chosen(&view, cx), Some(30));
    let there = cx.debug_bounds("overview-tile-30").expect("out of view");
    assert!(there.bottom() <= px(700.0), "{there:?}");
    press(cx);

    ask_approval(&view, 7, cx);
    press(cx);
    assert_eq!((tiles(&view, cx)[0], chosen(&view, cx)), (7, Some(7)));
    let first = cx.debug_bounds("overview-tile-7").expect("out of view");
    assert!(first.top() > px(TITLE_BAR_HEIGHT), "{first:?}");
    let before = top(cx);
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    assert_eq!(top(cx), before - px(120.0), "the wheel over a tile");
    keys("shift-tab", cx);
    let last = chosen(&view, cx).unwrap();
    let there = cx.debug_bounds(format!("overview-tile-{last}").leak()).expect("out of view");
    assert!(there.bottom() <= px(700.0), "{there:?}");
}

/// WHEN a key for something beside the panes is pressed there THEN nothing changes unseen, and the
/// one that goes into the projects leads back first.
#[gpui::test]
fn the_other_keys_change_nothing_unseen(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let beside = |cx: &mut Cx| {
        cx.update(|_, cx| (view.read(cx).sidebar.visible, view.read(cx).side.shown_width()))
    };
    let before = beside(cx);
    press(cx);
    cx.dispatch_action(crate::workspace::ToggleSidebar);
    cx.dispatch_action(crate::workspace::ToggleSidePanel);
    cx.dispatch_action(crate::workspace::NextPane);
    draw(cx);
    assert_eq!((at(&view, cx), chosen(&view, cx)), ((true, 1), Some(4)));
    cx.dispatch_action(crate::workspace::PrevPane);
    assert_eq!(chosen(&view, cx), Some(1));
    press(cx);
    assert_eq!((at(&view, cx).0, beside(cx)), (false, before));
    press(cx);
    cx.dispatch_action(crate::workspace::GoToProjects);
    draw(cx);
    let keys = cx.update(|window, cx| view.read(cx).list_has_keys(window).is_some());
    assert!(!at(&view, cx).0 && keys, "the projects have no keyboard");
}

/// WHEN a pane is split from the wall THEN it is the one with the ring, and the wall is left for it.
#[gpui::test]
fn a_split_goes_to_the_pane_with_the_ring(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    cx.dispatch_action(crate::workspace::NextPane);
    let pane = chosen(&view, cx).unwrap();
    assert_ne!(pane, 1);
    cx.dispatch_action(crate::workspace::SplitRight);
    draw(cx);
    let (wall, new) = at(&view, cx);
    let beside = cx.update(|_, cx| {
        let panes = trunkr_core::layout::panes(view.read(cx).tabs.active());
        let at = panes.iter().position(|id| *id == pane).unwrap();
        panes.get(at + 1).copied()
    });
    assert_eq!((wall, beside), (false, Some(new)));
}

/// WHEN the card of the plans is open THEN it goes for the wall, and one Esc leads back.
#[gpui::test]
fn the_card_of_the_plans_goes_for_the_wall(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_plans(window, cx)));
    draw(cx);
    let open = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).plans.is_open());
    assert!(open(cx));
    press(cx);
    assert_eq!((at(&view, cx).0, open(cx)), (true, false));
    keys("escape", cx);
    assert!(!at(&view, cx).0);
}

/// WHEN an agent works and says no more than that THEN its tile says so.
#[gpui::test]
fn who_works_says_so(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    set_info(&view, 4, PulseInfo { status: Status::Working, ..Default::default() }, cx);
    press(cx);
    let doing = cx.update(|_, cx| {
        let shown = tile::Shown::of(view.read(cx), 4, false, None, cx).unwrap();
        shown.doing.map(|doing| doing.to_string())
    });
    assert_eq!(doing.as_deref(), Some("Working"));
}

/// WHEN a pane is on the wall THEN its program keeps the size it has.
#[gpui::test]
fn no_program_hears_of_another_size(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let sizes = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            [1, 2, 3, 4].map(|pane| ws.panes[&pane].view.read(cx).drawn_size())
        })
    };
    let before = sizes(cx);
    press(cx);
    assert_eq!(sizes(cx), before);
    keys("escape", cx);
    assert_eq!(sizes(cx), before, "on the way back");
    draw(cx);
    assert_eq!(sizes(cx), before);
}

/// WHEN a web page has loaded THEN its picture is there for its tile, also once it is out of sight,
/// and goes with its pane; WHEN the key is pressed twice before the wall is there THEN it stays away.
#[cfg(page)]
#[gpui::test]
fn a_page_has_its_picture_as_long_as_its_pane(cx: &mut TestAppContext) {
    use trunkr_core::layout::Dir;
    let (view, cx) = window(cx);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(40, 30).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            assert!(ws.tabs.split(1, Dir::Row, 5, &Default::default()));
            ws.tabs.set_browser(5, serde_json::json!({"url": ""}));
            ws.activate(5, window, cx);
        })
    });
    draw(cx);
    let url = "http://localhost:5173/";
    let page = view.update(cx, |ws, _| ws.browser_view_of(5).unwrap());
    page.update(cx, |page, cx| {
        page.on_test_page(url, (&[], Some(&png)), cx);
        cx.notify();
    });
    draw(cx);
    let kept = |cx: &mut Cx| {
        draw(cx);
        cx.update(|_, cx| view.read(cx).overview.pictures.of(5, url).is_some())
    };
    assert!(!kept(cx), "taken before it is painted");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    assert!(kept(cx));
    for _ in 0..5 {
        page.update(cx, |_, cx| cx.notify());
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        draw(cx);
    }
    assert_eq!(page.update(cx, |page, _| page.shots()), 1, "a picture for every change");

    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.dispatch_action(ShowOverview);
    cx.dispatch_action(ShowOverview);
    draw(cx);
    assert!(!at(&view, cx).0, "the second press came to nothing");
    press(cx);
    assert!(at(&view, cx).0);
    assert!(cx.debug_bounds("tile-page").is_some());
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(5, window, cx)));
    assert!(!kept(cx), "the picture outlives its pane");
}

/// WHEN a web page is the active pane and the keys are in a field THEN they are in it again once the wall
/// is left.
#[cfg(page)]
#[gpui::test]
fn a_page_in_front_takes_no_keys(cx: &mut TestAppContext) {
    use trunkr_core::layout::Dir;
    let (view, cx) = window(cx);
    let field = cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            assert!(ws.tabs.split(1, Dir::Row, 5, &Default::default()));
            ws.tabs.set_browser(5, serde_json::json!({"url": ""}));
            ws.activate(5, window, cx);
            ws.side.show(crate::workspace::side_panel::SideTab::Files);
            let files = ws.files.as_ref().unwrap();
            crate::workspace::side_panel::SideTabView::focus(files.read(cx))
        })
    });
    draw(cx);
    cx.update(|window, cx| window.focus(&field, cx));
    press(cx);
    assert!(at(&view, cx).0);
    keys("escape", cx);
    assert_eq!(at(&view, cx), (false, 5));
    assert!(cx.update(|window, _| field.is_focused(window)), "the page has the keys");
}

/// WHEN an agent's page was not on screen since the start THEN its tile has the small picture the list of
/// pages keeps of it, and not one of another page.
#[gpui::test]
fn a_page_not_seen_yet_has_its_small_picture(cx: &mut TestAppContext) {
    let (view, cx, _two, data) = super::super::all_pages::tests::window(cx);
    let page = super::super::all_pages::tests::page("Sales", cx).unwrap();
    let file = data.path().join(crate::page_store::FOLDER).join(&page.newest().file);
    let url = trunkr_core::page_files::url_of(&file).unwrap();
    let tiles = data.path().join(crate::page_tiles::FOLDER);
    std::fs::create_dir_all(&tiles).unwrap();
    let sum = trunkr_chat::page::sum_in(&page.newest().file).unwrap();
    let mut picture = image::RgbaImage::new(40, 30);
    picture.put_pixel(9, 9, image::Rgba([255, 0, 0, 255]));
    picture.save(tiles.join(format!("{sum}-0a.png"))).unwrap();
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let layout = Default::default();
            for (pane, url) in [(11, url.as_str()), (12, "https://example.org/")] {
                assert!(ws.tabs.split(1, trunkr_core::layout::Dir::Row, pane, &layout));
                ws.tabs.set_browser(pane, serde_json::json!({"url": url}));
            }
            ws.toggle_overview(&ShowOverview, window, cx);
        })
    });
    cx.run_until_parked();
    let has = |pane, url: &str, cx: &mut Cx| {
        cx.update(|_, cx| view.read(cx).overview.pictures.of(pane, url).is_some())
    };
    assert!(has(11, &url, cx));
    assert!(!has(12, "https://example.org/", cx));
}
