//! Where on a pane a dragged pane header was let go: the middle swaps the two panes, a band along
//! each edge moves the dragged pane to that side of the target as a new split. The preview and the
//! drop ask this one function with the same rectangle and point, so the drop does what the preview
//! showed.

use crate::layout::{PaneId, Rect};
use crate::tree::Edge;

/// What a drop on a pane does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropZone {
    Swap,
    Edge(Edge),
}

/// The share of each axis that is an edge band (`EDGE_ZONE`): the middle, the swap, stays the
/// biggest target, and each band is measured on its own axis.
pub const EDGE_ZONE: f32 = 0.25;

/// The zone for pointer `(x, y)` over a pane at `rect` (same coordinates). In a corner the edge
/// the pointer is relatively nearer to wins; an exact tie goes left/right before top/bottom. A
/// point just outside counts for the edge it overshot; a rect without area, or a number that is
/// not finite, is a swap.
pub fn drop_target_for(rect: Rect, x: f32, y: f32) -> DropZone {
    let Rect { x: left, y: top, w: width, h: height } = rect;
    let finite = [left, top, width, height, x, y].iter().all(|v| v.is_finite());
    if !finite || width <= 0.0 || height <= 0.0 {
        return DropZone::Swap;
    }
    let fx = ((x - left) / width).clamp(0.0, 1.0);
    let fy = ((y - top) / height).clamp(0.0, 1.0);
    let near =
        [(Edge::Left, fx), (Edge::Right, 1.0 - fx), (Edge::Top, fy), (Edge::Bottom, 1.0 - fy)];
    // Ties are judged with a tolerance, so float rounding does not pick a corner's winner.
    const TIE: f32 = 1e-6;
    let mut best: Option<(Edge, f32)> = None;
    for (edge, d) in near {
        if d > EDGE_ZONE + TIE {
            continue;
        }
        if best.is_none_or(|(_, b)| d < b - TIE) {
            best = Some((edge, d));
        }
    }
    best.map_or(DropZone::Swap, |(edge, _)| DropZone::Edge(edge))
}

/// The side of a pane at `rect` pointer `(x, y)` is nearest to, for a dragged tab: it joins the
/// panes and cannot swap with one, so the middle counts for a side too. `None` for a rect without
/// area or a number that is not finite.
pub fn nearest_edge(rect: Rect, x: f32, y: f32) -> Option<Edge> {
    let Rect { x: left, y: top, w: width, h: height } = rect;
    let finite = [left, top, width, height, x, y].iter().all(|v| v.is_finite());
    if !finite || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let (fx, fy) = ((x - left) / width, (y - top) / height);
    let sides =
        [(Edge::Right, 1.0 - fx), (Edge::Left, fx), (Edge::Bottom, 1.0 - fy), (Edge::Top, fy)];
    sides.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).map(|(edge, _)| edge)
}

/// Whether a pane takes a dragged header at all (`acceptsSwapDrop`): not once Shift was held
/// during the drag (that drag tears the pane off), not its own header, and only from a pane of
/// the same tab.
pub fn accepts_drop(shift: bool, dragged: Option<PaneId>, target: PaneId, same_tab: bool) -> bool {
    !shift && dragged.is_some_and(|d| d != target) && same_tab
}

#[cfg(test)]
mod tests {
    use super::*;
    use DropZone::{Edge as E, Swap};

    const R: Rect = Rect { x: 100.0, y: 50.0, w: 400.0, h: 200.0 };

    fn at(fx: f32, fy: f32) -> DropZone {
        drop_target_for(R, R.x + fx * R.w, R.y + fy * R.h)
    }

    #[test]
    fn the_middle_swaps_and_each_band_is_its_edge() {
        let cases = [
            (0.5, 0.5, Swap),
            (0.2, 0.5, E(Edge::Left)),
            (0.8, 0.5, E(Edge::Right)),
            (0.5, 0.2, E(Edge::Top)),
            (0.5, 0.8, E(Edge::Bottom)),
            (0.0, 0.5, E(Edge::Left)),
            (1.0, 0.5, E(Edge::Right)),
            (0.5, 0.0, E(Edge::Top)),
            (0.5, 1.0, E(Edge::Bottom)),
            (0.26, 0.5, Swap),
            (0.74, 0.5, Swap),
            (0.5, 0.26, Swap),
            (0.5, 0.74, Swap),
            (0.3, 0.7, Swap),
        ];
        for (fx, fy, want) in cases {
            assert_eq!(at(fx, fy), want, "{fx} {fy}");
        }
    }

    #[test]
    fn a_corner_goes_to_the_nearer_edge_and_a_tie_to_the_side() {
        let cases = [
            (0.05, 0.2, E(Edge::Left)),
            (0.2, 0.05, E(Edge::Top)),
            (0.95, 0.2, E(Edge::Right)),
            (0.8, 0.05, E(Edge::Top)),
            (0.05, 0.8, E(Edge::Left)),
            (0.2, 0.95, E(Edge::Bottom)),
            (0.95, 0.8, E(Edge::Right)),
            (0.8, 0.95, E(Edge::Bottom)),
            (0.1, 0.1, E(Edge::Left)),
            (0.9, 0.1, E(Edge::Right)),
            (0.1, 0.9, E(Edge::Left)),
            (0.9, 0.9, E(Edge::Right)),
            (0.0, 0.0, E(Edge::Left)),
        ];
        for (fx, fy, want) in cases {
            assert_eq!(at(fx, fy), want, "{fx} {fy}");
        }
    }

    /// WHEN the pointer is in the middle of a pane THEN the nearest side counts for a tab.
    #[test]
    fn a_tab_always_goes_to_the_nearest_side() {
        let near = |fx: f32, fy: f32| nearest_edge(R, R.x + fx * R.w, R.y + fy * R.h);
        for (fx, fy, want) in [
            (0.45, 0.5, Edge::Left),
            (0.55, 0.5, Edge::Right),
            (0.5, 0.4, Edge::Top),
            (0.5, 0.6, Edge::Bottom),
            (0.1, 0.5, Edge::Left),
        ] {
            assert_eq!(near(fx, fy), Some(want), "{fx} {fy}");
        }
        assert_eq!(nearest_edge(Rect { x: 0.0, y: 0.0, w: 0.0, h: 9.0 }, 0.0, 0.0), None);
        assert_eq!(nearest_edge(R, f32::NAN, 0.0), None);
    }

    #[test]
    fn each_band_is_measured_on_its_own_axis() {
        let wide = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 100.0 };
        assert_eq!(drop_target_for(wide, 500.0, 20.0), E(Edge::Top));
        assert_eq!(drop_target_for(wide, 500.0, 30.0), Swap);
        assert_eq!(drop_target_for(wide, 200.0, 50.0), E(Edge::Left));
        assert_eq!(drop_target_for(wide, 100.0, 5.0), E(Edge::Top));
    }

    #[test]
    fn outside_points_clamp_and_broken_rects_swap() {
        assert_eq!(drop_target_for(R, 90.0, 150.0), E(Edge::Left));
        assert_eq!(drop_target_for(R, 300.0, 300.0), E(Edge::Bottom));
        assert_eq!(drop_target_for(Rect { w: 0.0, ..R }, 100.0, 50.0), Swap);
        assert_eq!(drop_target_for(Rect { h: -1.0, ..R }, 100.0, 50.0), Swap);
        assert_eq!(drop_target_for(R, f32::NAN, 50.0), Swap);
        assert_eq!(drop_target_for(Rect { x: f32::INFINITY, ..R }, 100.0, 50.0), Swap);
    }

    #[test]
    fn a_pane_takes_only_another_panes_header_of_its_tab_without_shift() {
        assert!(accepts_drop(false, Some(1), 2, true));
        assert!(!accepts_drop(true, Some(1), 2, true));
        assert!(!accepts_drop(false, Some(2), 2, true));
        assert!(!accepts_drop(false, None, 2, true));
        assert!(!accepts_drop(false, Some(1), 2, false));
    }
}
