//! The panes in windows of their own come back after a restart, each where it stood: the session
//! keeps their places beside its tabs (`ui.ownWindows`, on this device only), in which they are
//! docked as ever. One whose screen is gone stays in its tab.

use gpui::{Bounds, Context, Window, WindowBounds, WindowOptions, point, px, size};
use serde_json::{Value, json};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::tearoff::PANE_WINDOW_MIN;
use trunkr_core::window_place::{Rect, WindowPlace};

use super::Workspace;
use super::tearoff::PaneWindow;
use crate::config::AppConfig;

/// Their places in the config's `ui`.
pub(super) const KEY: &str = "ownWindows";

impl PaneWindow {
    /// Tells the workspace where this window stands.
    pub(super) fn note_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (bounds, view) = (window.window_bounds(), window.viewport_size());
        let place = WindowPlace {
            rect: crate::screen_rect(bounds.get_bounds()),
            maximised: matches!(bounds, WindowBounds::Maximized(_)),
            screen: window.display(cx).and_then(|screen| crate::screen_name(&*screen)),
            view: (view.width.into(), view.height.into()),
        };
        let (workspace, pane) = (self.workspace.clone(), self.pane);
        // The workspace may be what moved it.
        cx.defer(move |cx| {
            let _ = workspace.update(cx, |ws, _| ws.note_own_place(pane, &place));
        });
    }
}

impl Workspace {
    fn note_own_place(&mut self, pane: PaneId, place: &WindowPlace) {
        let Some(own) = self.detached.panes.get_mut(&pane) else { return };
        let mut place = place.to_value();
        place["leaf"] = json!(layout::leaf_id(pane));
        if parse(&place).is_some() {
            own.place = Some(place);
        }
    }

    /// Where the windows stand, for the next start.
    pub(super) fn own_places(&self) -> Vec<Value> {
        let mut out: Vec<_> = self.detached.panes.iter().collect();
        out.sort_by_key(|(pane, _)| **pane);
        let places = out.into_iter().filter_map(|(_, own)| own.place.clone());
        // Those of the last run that are not back yet, and at the end those of this one.
        places.chain(self.detached.back.iter().cloned()).collect()
    }

    /// What the session keeps of them; `None` where it never named one.
    pub(super) fn own_windows_to_save(&self) -> Option<Value> {
        let places = self.own_places();
        (self.detached.saved || !places.is_empty()).then_some(Value::Array(places))
    }

    /// Takes over what the last run left, and opens those windows once this one is there.
    pub(super) fn own_windows_back(&mut self, window: &Window, cx: &mut Context<Self>) {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let Some(kept) = ui.and_then(|ui| ui.get(KEY)?.as_array()).cloned() else { return };
        self.detached.saved = true;
        self.detached.back = kept.into_iter().filter(|place| parse(place).is_some()).collect();
        if self.detached.back.is_empty() {
            return;
        }
        cx.defer_in(window, |ws, window, cx| {
            let back = std::mem::take(&mut ws.detached.back);
            for (pane, place) in back.iter().filter_map(parse) {
                ws.own_window_back(pane, &place, window, cx);
            }
            // The keys are in the main window, which is in front.
            window.activate_window();
        });
    }

    fn own_window_back(
        &mut self,
        pane: PaneId,
        place: &WindowPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.panes.contains_key(&pane) || self.leaves_window(pane).is_err() {
            return;
        }
        let (screens, there) = crate::screens(window.display(cx), cx);
        let Some((Rect { x, y, w, h }, screen)) = place.on_its_own(&there) else { return };
        let bounds = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let opens = WindowOptions {
            window_bounds: Some(match place.maximised {
                true => WindowBounds::Maximized(bounds),
                false => WindowBounds::Windowed(bounds),
            }),
            display_id: Some(screens[screen].id()),
            focus: false,
            ..WindowOptions::default()
        };
        self.open_own_window(pane, opens, window, cx);
    }
}

/// A kept place and the pane it is of.
fn parse(place: &Value) -> Option<(PaneId, WindowPlace)> {
    let pane = layout::pane_of(place.get("leaf")?.as_str()?)?;
    let least = (PANE_WINDOW_MIN.width, PANE_WINDOW_MIN.height);
    Some((pane, WindowPlace::parse_least(place, least)?))
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, point, px};

    use super::super::tearoff::tests::{setup, setup_kept};
    use super::*;

    fn kept(leaf: u64, x: f32) -> Value {
        json!({"leaf": layout::leaf_id(leaf), "x": x, "y": 80, "w": 700, "h": 500,
               "maximized": false, "screen": null, "view": [700, 500]})
    }

    /// WHEN a pane is in a window of its own THEN the session says where, also as the app quits, and
    /// once it is back in its tab says so no more.
    #[gpui::test]
    fn the_session_keeps_where_a_window_stands(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let saved = |ws: &Workspace| ws.session_state().1.get(KEY).cloned();
        cx.update(|_, cx| assert_eq!(saved(view.read(cx)), None, "nothing ever was"));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.tear_off(2, point(px(200.0), px(150.0)), window, cx))
        });
        cx.run_until_parked();
        let places = cx.update(|_, cx| saved(view.read(cx))).expect("nothing is kept");
        let (pane, place) = parse(&places[0]).expect("not a place");
        assert_eq!((pane, place.maximised), (2, false));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.redock_detached(2, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(saved(view.read(cx)), Some(json!([]))));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.tear_off(2, point(px(200.0), px(150.0)), window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.redock_all_for_save(cx));
            let left = saved(view.read(cx)).expect("the quit forgot it");
            assert_eq!(parse(&left[0]).map(|(pane, _)| pane), Some(2));
        });
    }

    /// WHEN the app starts again THEN the pane is out in a window where that stood; one whose place
    /// is on no screen stays in its tab, as does one that is gone.
    #[gpui::test]
    fn a_window_of_its_own_comes_back(cx: &mut TestAppContext) {
        let (view, cx) = setup_kept(cx, json!([kept(2, 120.0), kept(1, 9000.0), kept(77, 10.0)]));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.detached.panes.keys().copied().collect::<Vec<_>>(), [2]);
            assert_eq!(ws.active, 1);
            let own = ws.detached.panes[&2].window;
            let at = own.update(cx, |_, window, _| window.bounds().origin).unwrap();
            assert_eq!(at, point(px(120.0), px(80.0)));
        });
    }
}
