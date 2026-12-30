//! The strip as the tab in front becomes a project's: it shows that project's tabs from then on, and
//! the chips that are still there glide to their new places while the others fade where they were.
//! At rest, and while nothing may move, it is not there.

use std::cell::{Cell, RefCell};

use gpui::{AnyElement, App, SharedString, div, prelude::*, px};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::header_fit::GAP;
use trunkr_core::layout::TabKey;
use trunkr_ui::{hsla, motion};

use super::{CHIP_H, DOC_ICON, HEIGHT, chip_box};
use crate::chat_pane::stage::{Beat, GLIDE, Spring, lerp, smooth};
use crate::icons::PaneMark;
use crate::workspace::Workspace;
use crate::workspace::sidebar::{Cut, name};

/// A tab's chip where it was drawn.
#[derive(Clone)]
struct Drawn {
    tab: TabKey,
    x: f32,
    width: f32,
    title: SharedString,
    mark: PaneMark,
}

#[derive(Default)]
pub(in crate::workspace) struct Shift {
    /// The chips of the last frame, from left to right.
    drawn: RefCell<Vec<Drawn>>,
    now: RefCell<Option<Moving>>,
    /// Where the next chip of this frame goes.
    at: Cell<f32>,
}

struct Moving {
    /// The chips as they were.
    were: Vec<Drawn>,
    goes: Spring,
    beat: Beat,
}

impl Workspace {
    /// The strip is about to show the tabs of another project, with the same one in front.
    pub(in crate::workspace) fn strip_shifts(&self, cx: &App) {
        let mut goes = Spring::new(0.0, GLIDE);
        goes.to = 1.0;
        let were = self.strip_shift.drawn.borrow().clone();
        let moving = Moving { were, goes, beat: Beat::default() };
        *self.strip_shift.now.borrow_mut() = motion::moving(cx).then_some(moving);
    }

    /// Begins a frame of the strip.
    pub(super) fn step_shift(&self, cx: &App) {
        self.strip_shift.drawn.borrow_mut().clear();
        self.strip_shift.at.set(0.0);
        let mut now = self.strip_shift.now.borrow_mut();
        let Some(moving) = now.as_mut() else { return };
        let pace = motion::ms(cx, 1000) as f32 / 1000.0;
        if pace > 0.0 {
            moving.goes.run(moving.beat.passed(true) / pace);
        }
        if pace == 0.0 || moving.goes.rests() {
            now.take();
        }
    }

    /// How far from its place the chip of tab `index`, `width` wide there, is drawn, and how wide.
    pub(super) fn shifted(&self, index: usize, width: f32, cx: &App) -> (f32, f32) {
        let x = self.strip_shift.at.replace(self.strip_shift.at.get() + width + GAP);
        let (Some(tab), Some(&first)) =
            (self.tabs.tab_key(index), self.panes_in_tab(index).first())
        else {
            return (0.0, width);
        };
        let (title, mark) = (self.tab_label(index, cx), self.pane_mark(first, cx));
        self.strip_shift.drawn.borrow_mut().push(Drawn { tab, x, width, title, mark });
        let now = self.strip_shift.now.borrow();
        let was = now.as_ref().and_then(|moving| {
            Some((moving.goes.now, moving.were.iter().find(|was| was.tab == tab)?))
        });
        was.map_or((0.0, width), |(p, was)| {
            (lerp(was.x, x, p) - x, lerp(was.width, width, p).max(0.0))
        })
    }

    /// Where the chip of the tab in front begins in the strip, and how wide it is.
    pub(in crate::workspace) fn front_chip(&self) -> Option<(f32, f32)> {
        let front = self.tabs.tab_key(self.tabs.active_index())?;
        let drawn = self.strip_shift.drawn.borrow();
        drawn.iter().find(|chip| chip.tab == front).map(|chip| (chip.x, chip.width))
    }

    /// The chips that are in the strip no more, on their way out, and the next frame.
    pub(super) fn chips_going(&self, t: &ChromeTheme, cx: &App) -> Vec<AnyElement> {
        let now = self.strip_shift.now.borrow();
        let Some(moving) = now.as_ref() else { return Vec::new() };
        let drawn = self.strip_shift.drawn.borrow();
        let gone = moving.were.iter().filter(|was| drawn.iter().all(|now| now.tab != was.tab));
        let left = 1.0 - smooth(0.0, 0.5, moving.goes.now);
        let chip = |(at, was): (usize, &Drawn)| {
            let mark = was.mark.draw(DOC_ICON, t.text_faint);
            let chip = chip_box(("chip-going", at), false, t, cx).w(px(was.width));
            let chip = chip.child(mark).child(name(was.title.clone(), &Cut::default(), false, t));
            let place = div().absolute().left(px(was.x)).top(px((HEIGHT - CHIP_H) / 2.0));
            place.opacity(left).text_color(hsla(t.text_dim)).child(chip).into_any_element()
        };
        let mut all: Vec<_> = gone.enumerate().map(chip).collect();
        let next = gpui::canvas(|_, _, _| (), |_, _, window, _| window.request_animation_frame());
        all.push(next.absolute().size_0().into_any_element());
        all
    }
}
