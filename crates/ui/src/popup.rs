//! An element placed over everything else, kept inside the window: a menu at a point, shifted to
//! stay 8 px from every edge; a list or tooltip next to the element it belongs to, below it if it
//! fits there, else above. The rules are `trunkr_core::placement`; this element only measures and
//! moves.

use gpui::{
    AnyElement, App, Bounds, Display, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ParentElement, Pixels, Point, Position, Style, Window, point, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::placement::{
    Align, Rect, above_point, below_or_above, beside_column, beside_menu, clamp_into_viewport,
    dropdown,
};

#[derive(Clone, Copy)]
pub enum Place {
    /// At this window point, shifted inside the window (a context menu).
    At(Point<Pixels>),
    /// With its bottom edge at this window point, shifted inside the window (a menu opened off a
    /// control at the bottom of the window).
    Above(Point<Pixels>),
    /// Next to this element's bounds with this gap: below if it fits, else above.
    Beside(Bounds<Pixels>, f32),
    /// Beside the `column` its element is in, right of it where there is room, `gap` from it, the
    /// middle of its first line, `line` below its top, on the element's; with no room on either
    /// side, as `Beside`.
    Column { of: Bounds<Pixels>, column: Bounds<Pixels>, gap: f32, line: f32 },
    /// A menu hanging off the button it was opened by (#674), or off the row a key asked for it in:
    /// below it if it fits, else above, this edge on the button's; with room on neither side beside
    /// it.
    Dropdown(Bounds<Pixels>, Align),
    /// A submenu: beside its `menu`, level with its `row` (right, else left).
    Submenu { menu: Bounds<Pixels>, row: Bounds<Pixels> },
}

/// The menu of a right-click.
impl From<Point<Pixels>> for Place {
    fn from(at: Point<Pixels>) -> Self {
        Place::At(at)
    }
}

/// The menu a key asked for in this row, which stays in view.
impl From<Bounds<Pixels>> for Place {
    fn from(row: Bounds<Pixels>) -> Self {
        Place::Dropdown(row, Align::Left)
    }
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect {
        x: b.origin.x.as_f32(),
        y: b.origin.y.as_f32(),
        w: b.size.width.as_f32(),
        h: b.size.height.as_f32(),
    }
}

/// Asked before painting: whether the popup belongs in this frame.
type PaintIf = Box<dyn Fn(&mut Window, &mut App) -> bool>;

pub struct Popup {
    place: Place,
    children: Vec<AnyElement>,
    paint_if: Option<PaintIf>,
}

impl Popup {
    pub fn new(place: Place) -> Self {
        Popup { place, children: Vec::new(), paint_if: None }
    }

    /// Asked when the popup is about to be painted, after the rest of the frame: `false` leaves
    /// it out of this frame.
    pub fn paint_if(mut self, check: impl Fn(&mut Window, &mut App) -> bool + 'static) -> Self {
        self.paint_if = Some(Box::new(check));
        self
    }
}

impl ParentElement for Popup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

pub struct PopupLayout {
    child_layout_ids: Vec<LayoutId>,
}

impl Element for Popup {
    type RequestLayoutState = PopupLayout;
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child_layout_ids: Vec<_> =
            self.children.iter_mut().map(|child| child.request_layout(window, cx)).collect();
        let style =
            Style { position: Position::Absolute, display: Display::Flex, ..Style::default() };
        let layout_id = window.request_layout(style, child_layout_ids.iter().copied(), cx);
        (layout_id, PopupLayout { child_layout_ids })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(size) = layout
            .child_layout_ids
            .iter()
            .map(|id| window.layout_bounds(*id))
            .reduce(|a, b| a.union(&b))
            .map(|b| b.size)
        else {
            return;
        };
        let (w, h) = (size.width.as_f32(), size.height.as_f32());
        let view = window.viewport_size();
        let (vw, vh) = (view.width.as_f32(), view.height.as_f32());
        let edge = tokens::MENU_EDGE;
        let (x, y) = match self.place {
            Place::At(p) => clamp_into_viewport(p.x.as_f32(), p.y.as_f32(), w, h, vw, vh, edge),
            Place::Above(p) => above_point(p.x.as_f32(), p.y.as_f32(), w, h, vw, vh, edge),
            Place::Beside(anchor, gap) => below_or_above(rect(anchor), w, h, vw, vh, gap, edge),
            Place::Column { of, column, gap, line } => {
                beside_column(rect(of), rect(column), line, w, h, vw, vh, gap, edge)
            }
            Place::Dropdown(button, align) => dropdown(rect(button), align, w, h, vw, vh, edge),
            Place::Submenu { menu, row } => beside_menu(rect(menu), rect(row), w, h, vw, vh, edge),
        };
        let offset = point(px(x.round()), px(y.round())) - bounds.origin;
        window.with_element_offset(offset, |window| {
            for child in &mut self.children {
                child.prepaint(window, cx);
            }
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.paint_if.as_ref().is_some_and(|check| !check(window, cx)) {
            return;
        }
        for child in &mut self.children {
            child.paint(window, cx);
        }
    }
}

impl IntoElement for Popup {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
