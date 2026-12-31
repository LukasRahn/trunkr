//! Find in a document that is only read: a diff, a check's log. The bar is the one of an open file
//! ([`crate::find_bar`]); what is looked through, and how a match shows, is the document's
//! ([`Finds`]). Enter goes to the next match, Shift+Enter to the one before, Esc closes the bar and
//! leaves the match marked.

use gpui::{
    Action, App, Context, Div, Entity, FocusHandle, Focusable as _, Hsla, KeyBinding, Pixels, Rgba,
    Stateful, Subscription, Window, actions, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::find_text;
use trunkr_ui::{FieldLook, Size, TextField, TextFieldEvent, TextFieldOptions, hsla};

use crate::find_bar::{FindPress, Over, find_bar};

actions!(finder, [Find, Previous, Close]);

/// The bar's own keys, over the document's.
const CONTEXT: &str = "DocFind";

/// Bound with the app's own keys (`bind_all_keys`). The chord that opens it is the user's ([`Find`]).
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![KeyBinding::new("escape", Close, c), KeyBinding::new("shift-enter", Previous, c)]
}

/// The ground under what was found. The one that is stepped to is marked as text is.
pub(crate) fn found_ground(t: &ChromeTheme) -> Hsla {
    hsla(t.warning.with_alpha(0.35))
}

/// `top` laid over `under`, in one: the one stepped to stands out among those that were found.
pub(crate) fn layered(under: Hsla, top: Hsla) -> Hsla {
    let (u, t) = (Rgba::from(under), Rgba::from(top));
    let a = t.a + u.a * (1.0 - t.a);
    if a <= 0.0 {
        return top;
    }
    let mix = |u_part: f32, t_part: f32| (t_part * t.a + u_part * u.a * (1.0 - t.a)) / a;
    Rgba { r: mix(u.r, t.r), g: mix(u.g, t.g), b: mix(u.b, t.b), a }.into()
}

/// The bar while it is open.
pub(crate) struct Finder {
    field: Entity<TextField>,
    query: String,
    count: usize,
    current: Option<usize>,
    _typed: Subscription,
}

/// A document that is looked through.
pub(crate) trait Finds: Sized + 'static {
    fn finder(&mut self) -> &mut Option<Finder>;
    /// Whether there is a text to look through now.
    fn can_find(&self) -> bool;
    /// How often `query` stands there now. An empty one takes every trace of the last away.
    fn look_for(&mut self, query: &str, cx: &mut Context<Self>) -> usize;
    /// The first of the matches from what is in view.
    fn first(&self, window: &Window, cx: &App) -> Option<usize>;
    /// Marks match `n` and brings it into view.
    fn show_match(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>);
    /// Takes the keys again when the bar goes.
    fn own_focus(&self) -> FocusHandle;
    /// How wide it was drawn last.
    fn wide(&self) -> Pixels;
}

/// In a document narrower than this the bar would lie over its first lines.
const NARROW: f32 = 560.0;

/// Where the bar stands: in a line of its own above what is looked through, or over it.
#[derive(Default)]
pub(crate) struct Placed {
    pub line: Option<Div>,
    pub over: Option<Div>,
}

/// `bar` at the top right of a document that is `wide`.
pub(crate) fn placed(bar: Stateful<Div>, wide: Pixels) -> Placed {
    let end = div().flex().justify_end();
    if wide > px(0.0) && wide < px(NARROW) {
        let line = end.flex_none().w_full().px(px(tokens::SPACE_SM)).py(px(tokens::SPACE_XS));
        return Placed { line: Some(line.child(bar.shadow(Vec::new()))), over: None };
    }
    // The room it has: never past the document's left edge.
    let over = end
        .absolute()
        .top(px(tokens::SPACE_SM))
        .left(px(tokens::SPACE_SM))
        .right(px(tokens::SPACE_LG));
    Placed { line: None, over: Some(over.child(bar)) }
}

/// Opens the bar, or goes back to it with its words selected.
pub(crate) fn open<V: Finds>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    if !view.can_find() {
        return;
    }
    if view.finder().is_none() {
        let field = cx.new(|cx| {
            let options = TextFieldOptions {
                size: Size::Compact,
                placeholder: "Find\u{2026}".into(),
                ..TextFieldOptions::default()
            };
            TextField::new(options, cx).look(FieldLook::Find)
        });
        let typed = cx.subscribe_in(&field, window, |view, field, event, window, cx| match event {
            // Enter reaches the field too, as a change that is none.
            TextFieldEvent::Changed => {
                let query = field.read(cx).text(cx).to_string();
                if view.finder().as_ref().is_some_and(|bar| bar.query != query) {
                    run(view, query, window, cx);
                }
            }
            TextFieldEvent::Submit => step(view, true, window, cx),
        });
        *view.finder() =
            Some(Finder { field, query: String::new(), count: 0, current: None, _typed: typed });
    }
    let Some(field) = view.finder().as_ref().map(|bar| bar.field.clone()) else { return };
    window.focus(&field.focus_handle(cx), cx);
    field.update(cx, |field, cx| field.select_all(cx));
    let query = field.read(cx).text(cx).to_string();
    run(view, query, window, cx);
}

fn run<V: Finds>(view: &mut V, query: String, window: &mut Window, cx: &mut Context<V>) {
    let count = view.look_for(&query, cx);
    let first = view.first(window, cx);
    let Some(bar) = view.finder() else { return };
    (bar.count, bar.current, bar.query) = (count, first, query);
    if let Some(first) = first {
        view.show_match(first, window, cx);
    }
    cx.notify();
}

/// The document's text is another one now: the matches are the ones in it, and nothing moves.
pub(crate) fn again<V: Finds>(view: &mut V, cx: &mut Context<V>) {
    let Some(query) = view.finder().as_ref().map(|bar| bar.query.clone()) else { return };
    let count = view.look_for(&query, cx);
    if let Some(bar) = view.finder() {
        bar.count = count;
        bar.current = bar.current.filter(|at| *at < count);
    }
}

fn step<V: Finds>(view: &mut V, forward: bool, window: &mut Window, cx: &mut Context<V>) {
    let Some(bar) = view.finder() else { return };
    bar.current = find_text::step(bar.count, bar.current, forward);
    if let Some(at) = bar.current {
        view.show_match(at, window, cx);
    }
    cx.notify();
}

pub(crate) fn close<V: Finds>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    if view.finder().take().is_some() {
        view.look_for("", cx);
        window.focus(&view.own_focus(), cx);
        cx.notify();
    }
}

/// `doc` with the bar's actions; [`Find`] opens it wherever in `doc` the keyboard is.
pub(crate) fn hears<V: Finds>(doc: Div, cx: &mut Context<V>) -> Div {
    fn on<V: Finds, A: Action>(
        doc: Div,
        cx: &mut Context<V>,
        act: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> Div {
        doc.on_action(cx.listener(move |view, _: &A, window, cx| act(view, window, cx)))
    }
    let doc = on::<V, Find>(doc, cx, open);
    let doc = on::<V, Previous>(doc, cx, |view, window, cx| step(view, false, window, cx));
    on::<V, Close>(doc, cx, close)
}

/// The bar of `view`, while it is open.
pub(crate) fn render<V: Finds>(view: &mut V, t: &ChromeTheme, cx: &mut Context<V>) -> Placed {
    let (this, wide, finds) = (cx.weak_entity(), view.wide(), view.can_find());
    let Some(bar) = view.finder().as_ref().filter(|_| finds) else { return Placed::default() };
    let press = move |press, window: &mut Window, cx: &mut App| {
        let _ = this.update(cx, |view, cx| {
            if press == FindPress::Close {
                return close(view, window, cx);
            }
            // The keyboard stays in the field.
            if let Some(field) = view.finder().as_ref().map(|bar| bar.field.clone()) {
                window.focus(&field.focus_handle(cx), cx);
            }
            step(view, press == FindPress::Next, window, cx);
        });
    };
    let count = (bar.current, bar.count);
    let bar = find_bar(Over::Document, bar.field.clone(), &bar.query, count, true, t, press);
    placed(bar.debug_selector(|| "doc-find".into()).key_context(CONTEXT), wide)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ground_lies_over_another() {
        let colour = |r, a| Hsla::from(Rgba { r, g: 0.0, b: 0.0, a });
        let red = |under, top| {
            let both = Rgba::from(layered(under, top));
            ((both.r * 100.0).round(), (both.a * 100.0).round())
        };
        assert_eq!(red(colour(1.0, 1.0), colour(0.0, 0.5)), (50.0, 100.0));
        assert_eq!(red(colour(1.0, 0.5), colour(1.0, 0.5)), (100.0, 75.0));
        assert_eq!(red(colour(1.0, 0.0), colour(0.5, 0.0)).1, 0.0);
    }
}
