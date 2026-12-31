//! The parts of Home on their way: one that has another place than in the last frame glides there,
//! whatever it was that moved it, and one that is new fades in. A part is found by its name. Its
//! place is measured from the top of what scrolls, so nothing glides as the page is scrolled. The page
//! itself glides to a part that came up out of sight ([`Glides::seek`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScrollHandle, SharedString, Window, canvas, point, prelude::*, px,
};
use trunkr_ui::motion;

use crate::chat_pane::stage::{Beat, FADE, GLIDE, Spring};

/// The room between a part the page goes to and the page's edge.
const AIR: f32 = 16.0;

/// The page on its way to a part.
struct Seek {
    part: SharedString,
    /// What stays in sight over it.
    under: SharedString,
    /// How far the page is scrolled; `None` until the part was drawn.
    y: Option<Spring>,
    /// Frames without the part.
    missed: u8,
}

struct Part {
    y: Spring,
    tall: f32,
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
    seek: Option<Seek>,
}

/// The parts of one page.
#[derive(Clone, Default)]
pub(super) struct Glides(Rc<RefCell<All>>);

impl Glides {
    /// The page comes up anew: nothing in it is on its way.
    pub(super) fn begin_anew(&self) {
        *self.0.borrow_mut() = All { fresh: true, ..All::default() };
    }

    /// The page scrolls until all of `part` shows, as far as that leaves `under` in sight. The
    /// user's own scrolling ends it.
    pub(super) fn seek(&self, part: &'static str, under: &'static str) {
        let (part, under) = (part.into(), under.into());
        self.0.borrow_mut().seek = Some(Seek { part, under, y: None, missed: 0 });
    }

    /// Begins a frame of what `page` scrolls. `still`: what changes in it is where it goes at once.
    pub(super) fn begin(&self, still: bool, page: &ScrollHandle, cx: &App) {
        let mut all = self.0.borrow_mut();
        let pace = motion::ms(cx, 1000) as f32 / 1000.0;
        all.still = still || pace == 0.0;
        let moves = all.parts.values().any(moves) || all.seek.is_some();
        let secs = all.beat.passed(moves) / pace.max(0.001);
        let last = all.frame;
        all.parts.retain(|_, part| part.frame == last);
        for part in all.parts.values_mut() {
            part.y.run(secs);
            part.fade.run(secs);
        }
        all.go_on(secs, page);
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
            if all.parts.values().any(moves) || all.seek.is_some() {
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
            tall: 0.0,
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
    /// The page goes on to the part it seeks.
    fn go_on(&mut self, secs: f32, page: &ScrollHandle) {
        let Some(mut seek) = self.seek.take() else { return };
        let there = |name| self.parts.get(name).filter(|part| !part.y.now.is_nan());
        let Some(part) = there(&seek.part) else {
            seek.missed += 1;
            // One that does not come up is not waited for.
            self.seek = (seek.missed < 3).then_some(seek);
            return;
        };
        let at = -f32::from(page.offset().y);
        let y = seek.y.get_or_insert_with(|| Spring::new(at, GLIDE));
        // The user scrolls, or it is at the page's end.
        if (y.now - at).abs() > 1.0 {
            return;
        }
        let top = there(&seek.under).unwrap_or(part).y.to - AIR;
        let end = part.y.to + part.tall + AIR - f32::from(page.bounds().size.height);
        y.to = end.min(top).max(at);
        if self.still {
            y.set(y.to)
        } else {
            y.run(secs)
        }
        page.set_offset(point(px(0.0), px(-y.now)));
        self.seek = (!y.rests()).then_some(seek);
    }

    /// How far from its place at `y` the part `name`, `tall` high, is drawn.
    fn off(&mut self, name: &SharedString, y: f32, tall: f32) -> f32 {
        let still = self.still || self.fresh;
        let Some(part) = self.parts.get_mut(name) else { return 0.0 };
        part.tall = tall;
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
            all.off(&self.name, y, f32::from(bounds.size.height))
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
        all.off(&name.to_owned().into(), y, 100.0)
    }

    fn with(name: &str, all: &Glides) {
        let _ = all.part(name.to_owned(), gpui::div());
    }

    #[gpui::test]
    fn what_changes_its_place_glides_there(cx: &mut gpui::TestAppContext) {
        let glides = Glides::default();
        glides.begin_anew();
        cx.update(|cx| glides.begin(false, &ScrollHandle::new(), cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 100.0), 0.0, "it came with the page");
        glides.0.borrow_mut().fresh = false;
        cx.update(|cx| glides.begin(false, &ScrollHandle::new(), cx));
        with("a", &glides);
        let off = at(&mut glides.0.borrow_mut(), "a", 40.0);
        assert_eq!(off, 60.0, "it jumped");
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.update(|cx| glides.begin(false, &ScrollHandle::new(), cx));
        with("a", &glides);
        let on_its_way = at(&mut glides.0.borrow_mut(), "a", 40.0);
        assert!(on_its_way > 0.0 && on_its_way < 60.0, "{on_its_way}");
        cx.update(|cx| glides.begin(true, &ScrollHandle::new(), cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 40.0), 0.0, "still, it is where it goes");
    }

    #[gpui::test]
    fn what_went_is_new_when_it_comes_again(cx: &mut gpui::TestAppContext) {
        let glides = Glides::default();
        cx.update(|cx| glides.begin(false, &ScrollHandle::new(), cx));
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 10.0), 0.0);
        for _ in 0..2 {
            cx.update(|cx| glides.begin(false, &ScrollHandle::new(), cx));
        }
        with("a", &glides);
        assert_eq!(at(&mut glides.0.borrow_mut(), "a", 500.0), 0.0, "it came from its old place");
        assert_eq!(glides.0.borrow().parts[&SharedString::from("a")].fade.now, 0.0);
    }
}
