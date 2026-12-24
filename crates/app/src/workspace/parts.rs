//! The parts of the window chrome drawn as cached views of their own (#226): each pane's card
//! and the title bar. gpui never caches the root view, so without them every frame of the
//! window laid out every card's header again, also a frame that only moved one blinking line.
//!
//! A part draws from the workspace, so every notify of the workspace draws every part again,
//! as before. Only two kinds of frame leave the other parts as they were: a blink step, which
//! notifies just the parts it moves, and a pane's own notify (its output), which reaches its
//! card alone, the card being the pane view's parent.

use std::collections::HashMap;

use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, Render, StyleRefinement, WeakEntity,
    Window, div,
};
use manifold_core::layout::PaneId;
use manifold_ui::chrome;

use super::Workspace;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Card(PaneId),
    TitleBar,
}

pub(super) struct PartView {
    workspace: WeakEntity<Workspace>,
    part: Part,
    /// How often it was drawn, for the tests.
    #[cfg(test)]
    pub(super) draws: usize,
}

impl Render for PartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.draws += 1;
        }
        let part = self.part;
        let drawn = self.workspace.update(cx, |ws, cx| match part {
            Part::Card(id) => ws.render_card(id, cx),
            Part::TitleBar => {
                let t = *chrome(cx);
                ws.render_title_bar(&t, window, cx).into_any_element()
            }
        });
        drawn.unwrap_or_else(|_| div().into_any_element())
    }
}

/// The parts, each made when it is first drawn.
#[derive(Default)]
pub(super) struct Parts(pub(super) HashMap<Part, Entity<PartView>>);

impl Workspace {
    /// `part` as a cached view laid out at `style`, which must be its root's own size: a cached
    /// view is not measured. No window control area inside a part: gpui does not replay those
    /// when it reuses the view, so the window would stop answering to them (#248).
    pub(super) fn cached_part(
        &mut self,
        part: Part,
        style: StyleRefinement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let workspace = cx.weak_entity();
        let view = self.parts.0.entry(part).or_insert_with(|| {
            cx.new(|_| PartView {
                workspace,
                part,
                #[cfg(test)]
                draws: 0,
            })
        });
        view.clone().cached(style).into_any_element()
    }

    /// The workspace changed: every part is drawn again.
    pub(super) fn notify_parts(&self, cx: &mut Context<Self>) {
        for view in self.parts.0.values() {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Only `part` is drawn again, if it is drawn at all.
    pub(super) fn notify_part(&self, part: Part, cx: &mut Context<Self>) {
        if let Some(view) = self.parts.0.get(&part) {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// The cards of panes that are gone go too.
    pub(super) fn retain_parts(&mut self) {
        let panes = &self.panes;
        self.parts.0.retain(|part, _| match part {
            Part::Card(id) => panes.contains_key(id),
            Part::TitleBar => true,
        });
    }
}
