//! The parts of Home on their way: one that has another place than in the last frame glides there,
//! whatever it was that moved it, and one that is new fades in. A part is found by its name. Its
//! place is measured from the top of what scrolls, so nothing glides as the page is scrolled.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, SharedString, Window, canvas, point, prelude::*, px,
};
use trunkr_ui::motion;

use crate::chat_pane::stage::{Beat, FADE, GLIDE, Spring};

struct Part {
    y: Spring,
    /// How much of it is there, from 0 to 1.
    fade: Spring,
    frame: u64,
}

#[derive(Default)]
struct All {
    parts: HashMap<SharedString, Part>,
    beat: Beat,
    frame: u64,
    /// Where what scrolls begins in this frame.
    top: Pixels,
    /// Every part is where it goes at once.
    still: bool,
    /// What there is came with the page, and does not fade in.
    fresh: bool,
}

/// The parts of one page.
#[derive(Clone, Default)]
pub(super) struct Glides(Rc<RefCell<All>>);

impl Glides {
    /// The page comes up anew: nothing in it is on its way.
    pub(super) fn begin_anew(&self) {
        *self.0.borrow_mut() = All { fresh: true, ..All::default() };
    }

    /// Begins a frame. `still`: what changes in it is where it goes at once.
    pub(super) fn begin(&self, still: bool, cx: &App) {
        let mut all = self.0.borrow_mut();
        let pace = motion::ms(cx, 1000) as f32 / 1000.0;
        all.still = still || pace == 0.0;
        let moves = all.parts.values().any(moves);
        let secs = all.beat.passed(moves) / pace.max(0.001);
        let last = all.frame;
        all.parts.retain(|_, part| part.frame == last);
        for part in all.parts.values_mut() {
            part.y.run(secs);
            part.fade.run(secs);
        }
        all.frame += 1;
    }

    /// Stands before all that scrolls.
    pub(super) fn top(&self) -> impl IntoElement + use<> {
        let all = self.0.clone();
        canvas(move |at, _, _| all.borrow_mut().top = at.origin.y, |_, _, _, _| {})
            .absolute()
            .top_0()
            .size_0()
    }

    /// Stands behind all of it: asks for the next frame while something is on its way.
    pub(super) fn end(&self) -> impl IntoElement + use<> {
        let all = self.0.clone();
        let next = move |_, _, window: &mut Window, _: &mut App| {
            let mut all = all.borrow_mut();
            all.fresh = false;
            if all.parts.values().any(moves) {
                window.request_animation_frame();
            }
        };
        canvas(|_, _, _| (), next).absolute().size_0()
    }

    /// `child` as the part `name`.
    pub(super) fn part(
        &self,
        name: impl Into<SharedString>,
        child: impl IntoElement + 'static,
    ) -> Gliding {
        let name = name.into();
        let mut all = self.0.borrow_mut();
        let (frame, there) = (all.frame, all.fresh || all.still);
        let new = || Part {
            y: Spring::new(f32::NAN, GLIDE),
            fade: Spring::new(if there { 1.0 } else { 0.0 }, FADE),
            frame,
        };
        let part = all.parts.entry(name.clone()).or_insert_with(new);
        part.frame = frame;
        part.fade.to = 1.0;
        let child = gpui::div().w_full().opacity(part.fade.now.clamp(0.0, 1.0)).child(child);
        Gliding { name, child: child.into_any_element(), all: self.0.clone() }
    }
}

fn moves(part: &Part) -> bool {
    !part.y.now.is_nan() && !part.y.rests() || !part.fade.rests()
}

impl All {
    /// How far from its place at `y` the part `name` is drawn.
    fn off(&mut self, name: &SharedString, y: f32) -> f32 {
        let still = self.still || self.fresh;
        let Some(part) = self.parts.get_mut(name) else { return 0.0 };
        if part.y.now.is_nan() || still {
            part.y.set(y);
        }
        part.y.to = y;
        part.y.now - y
    }
}

pub(super) struct Gliding {
    name: SharedString,
    child: AnyElement,
    all: Rc<RefCell<All>>,
}

impl IntoElement for Gliding {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Gliding {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let off = {
            let mut all = self.all.borrow_mut();
            let y = f32::from(bounds.origin.y - all.top);
            all.off(&self.name, y)
        };
        window.with_element_offset(point(px(0.0), px(off)), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(all: &mut All, name: &str, y: f32) -> f32 {
        all.off(&name.to_owned().into(), y)
    }

    fn with(name: &str, all: &Glides) {
        let _ = all.part(name.to_owned(), gpui::div());
    }

    #[gpui::test]
    fn what_changes_its_place_glides_there(cx: &mut gpui::TestAppContext) {
        let glides = Glides::default();
        glides.begin_anew();
        cx.update(|cx| glides.begin(false, cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 100.0), 0.0, "it came with the page");
        glides.0.borrow_mut().fresh = false;
        cx.update(|cx| glides.begin(false, cx));
        with("a", &glides);
        let off = at(&mut glides.0.borrow_mut(), "a", 40.0);
        assert_eq!(off, 60.0, "it jumped");
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.update(|cx| glides.begin(false, cx));
        with("a", &glides);
        let on_its_way = at(&mut glides.0.borrow_mut(), "a", 40.0);
        assert!(on_its_way > 0.0 && on_its_way < 60.0, "{on_its_way}");
        cx.update(|cx| glides.begin(true, cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 40.0), 0.0, "still, it is where it goes");
    }

    #[gpui::test]
    fn what_went_is_new_when_it_comes_again(cx: &mut gpui::TestAppContext) {
        let glides = Glides::default();
        cx.update(|cx| glides.begin(false, cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 10.0), 0.0);
        for _ in 0..2 {
            cx.update(|cx| glides.begin(false, cx));
        }
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 500.0), 0.0, "it came from its old place");
        assert_eq!(glides.0.borrow().parts[&SharedString::from("a")].fade.now, 0.0);
    }
}
