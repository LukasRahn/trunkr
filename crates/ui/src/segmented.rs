//! The segmented control (`.seg`): a row of choices, the active one filled with an inset ring.
//! Each choice is a button as in Electron: a Tab stop that Enter or Space presses.

use std::rc::Rc;

use gpui::{
    App, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};

use crate::button::{CONTEXT, Press, own_focus};
use crate::hover::{HoverFade, between};
use crate::{focus_ring, focus_visible, hsla};

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A segmented control (`.seg`, also the sync unlock dialog's): `options` as (label, active); a
/// press picks that index.
pub fn segmented<L: Into<SharedString> + Clone>(
    id: &'static str,
    options: &[(L, bool)],
    t: &ChromeTheme,
    pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Segmented {
    let options = options.iter().map(|(label, on)| (label.clone().into(), *on)).collect();
    Segmented { id, options, t: *t, pick: Rc::new(pick) }
}

#[derive(IntoElement)]
pub struct Segmented {
    id: &'static str,
    options: Vec<(SharedString, bool)>,
    t: ChromeTheme,
    pick: Pick,
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.t;
        let radius = tokens::CTL_RADIUS_SM - 2.0;
        let id = self.id;
        let mut seg = div()
            .debug_selector(move || id.into())
            .flex()
            .h(px(tokens::CTL_H_SM))
            .p(px(2.0))
            .gap(px(2.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(crate::rpx(tokens::CTL_RADIUS_SM));
        for (i, (label, active)) in self.options.into_iter().enumerate() {
            let id = ElementId::from((self.id, i));
            let focus = own_focus(&id, window, cx);
            let ringed = focus_visible(&focus, window);
            // An option not picked eases into its hover look (`.seg button`'s transition).
            let fade = HoverFade::new(&id, window, cx);
            let a = if active { 0.0 } else { fade.amount(window, cx) };
            let (click, press) = (self.pick.clone(), self.pick.clone());
            seg = seg.child(
                div()
                    .id(id)
                    .key_context(CONTEXT)
                    .track_focus(&focus)
                    .relative()
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .rounded(crate::rpx(radius))
                    .cursor_pointer()
                    .text_size(px(tokens::CTL_FONT_SM))
                    .map(|d| {
                        // The active one's edge is an inset ring, not a border: no text moves when
                        // the choice changes.
                        if active {
                            d.bg(hsla(t.bg_active))
                                .text_color(hsla(t.text))
                                .font_weight(FontWeight::SEMIBOLD)
                                .shadow(vec![gpui::BoxShadow {
                                    color: hsla(t.border_active),
                                    offset: gpui::point(px(0.0), px(0.0)),
                                    blur_radius: px(0.0),
                                    spread_radius: px(1.0),
                                    inset: true,
                                }])
                        } else {
                            d.text_color(hsla(between(t.text_dim, t.text, a)))
                                .bg(hsla(between(Rgba::hexa(0, 0.0), t.hover, a)))
                                .font_weight(FontWeight::MEDIUM)
                        }
                    })
                    .when(ringed, |d| d.child(focus_ring(radius, 0.0, &t)))
                    .map(|d| fade.track(d))
                    .on_click(move |_, window, cx| click(i, window, cx))
                    .on_action(move |_: &Press, window, cx| press(i, window, cx))
                    .child(label),
            );
        }
        seg
    }
}
