//! Text that takes the room its row has left over (#803): never more than its own width, and less
//! when the row has less to spare, down to its floor ([`Leftover::floor`], nothing without one).
//! So it is cut before anything in the row that shrinks gives way. A shrink factor cannot do that
//! beside the pane header's ladder: one large enough to come first overflows f32, and a group that
//! takes even a fraction of a pixel of a shrink wraps its part away (taffy breaks a line on any
//! overflow).

use gpui::{
    AlignItems, AnyElement, App, Bounds, Display, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, Style, Window, px,
};

/// How much more a leftover asks for than anything else in its row that grows (a spacer): all the
/// room it can take, before the spacer gets any.
const FIRST: f32 = 1e6;

pub struct Leftover {
    text: SharedString,
    size: Pixels,
    max: Pixels,
    floor: Pixels,
    shrink: f32,
    child: AnyElement,
}

/// `child` showing `text` at font size `size`, as wide as that text (at most `max`) when the row
/// has the room, else as wide as the room it has. `child` fills it and cuts the text itself
/// (`.flex_1()` and a [`crate::cut_text`]).
pub fn leftover(
    text: impl Into<SharedString>,
    size: Pixels,
    max: Pixels,
    child: impl IntoElement,
) -> Leftover {
    let child = child.into_any_element();
    Leftover { text: text.into(), size, max, floor: px(0.0), shrink: 0.0, child }
}

impl Leftover {
    /// Never narrower than `floor` (or its text, when that is less) while the row can take room
    /// from what shrinks before it; then it shrinks with `shrink` as its flex shrink factor, as
    /// the row's other parts do. So a row too narrow for the rest still shows the text's start,
    /// cut, instead of leaving it out.
    pub fn floor(mut self, floor: Pixels, shrink: f32) -> Self {
        (self.floor, self.shrink) = (floor, shrink);
        self
    }
}

impl Element for Leftover {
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        // In the row's own font: the text style its parents set is in place while they lay out.
        let line = self.text.lines().next().unwrap_or_default();
        let run = window.text_style().to_run(line.len());
        let shaped =
            window.text_system().shape_line(line.to_owned().into(), self.size, &[run], None);
        // A pixel more, so that rounding never cuts a text that fits.
        let width = (shaped.width + px(1.0)).min(self.max);
        let child = self.child.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            align_items: Some(AlignItems::Center),
            flex_basis: self.floor.min(width).into(),
            flex_grow: FIRST,
            flex_shrink: self.shrink,
            ..Style::default()
        };
        style.min_size.width = px(0.0).into();
        style.max_size.width = width.into();
        (window.request_layout(style, [child], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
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
        self.child.paint(window, cx);
    }
}

impl IntoElement for Leftover {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
