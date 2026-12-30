//! A theme as a small window of its own: its ground with the light in it, its sidebar and title bar,
//! an agent's terminal in its colours, its corners and lines. What Settings' tiles and the
//! introduction's show. Under the pointer the terminal writes itself once; else nothing moves.

use std::rc::Rc;

use gpui::{
    AnimationExt, App, Bounds, ContentMask, Corners, ElementId, Global, Hsla, Pixels, Window,
    canvas, div, fill, point, prelude::*, px, size,
};
use trunkr_core::chrome::Rgba;
use trunkr_core::palette::Rgb;
use trunkr_core::syntax::Kind;
use trunkr_core::theme_file::Palette;
use trunkr_core::theme_style::{Fill, Style};
use trunkr_ui::hsla;
use trunkr_ui::motion::{self, Curve};

use super::appearance::ThemePick;
use crate::ground::{Ground, paint_fill, paint_fill_of};

/// A theme as its small window needs it.
pub(in crate::workspace) struct Look {
    pub(super) palette: Palette,
    style: Style,
    ground: Option<Rc<Ground>>,
}

/// The looks made so far: their pictures are made once.
#[derive(Default)]
struct Looks(Vec<(ThemePick, Rc<Look>)>);

impl Global for Looks {}

/// `pick`'s look; `None` for a theme file that is gone.
pub(in crate::workspace) fn look_of(pick: &ThemePick, cx: &mut App) -> Option<Rc<Look>> {
    let (palette, style) = match pick {
        ThemePick::Builtin(theme) => (Palette::builtin(*theme), Style::default()),
        ThemePick::File(id) => {
            let files = cx.try_global::<crate::theme_files::ThemeFiles>()?;
            let file = files.look.good.get(id)?;
            (file.palette, file.style.clone())
        }
    };
    let looks = cx.default_global::<Looks>();
    let at = looks.0.iter().position(|(have, _)| have == pick);
    let before = at.map(|at| looks.0[at].1.clone());
    if let Some(same) = before.as_ref().filter(|b| b.palette == palette && b.style == style) {
        return Some(same.clone());
    }
    let ground = Ground::small(&palette.chrome, &style);
    let look = Rc::new(Look { palette, style, ground });
    match at {
        Some(at) => looks.0[at].1 = look.clone(),
        None => looks.0.push((pick.clone(), look.clone())),
    }
    if let Some(gone) = before.and_then(|before| before.ground.clone()) {
        gone.let_go(cx);
    }
    Some(look)
}

/// A line of the terminal: its ground, then its words, how long and in which colour.
type Line<'a> = (Option<Rgba>, &'a [(f32, Rgba)]);

/// How long the terminal takes to write itself.
const WRITES_MS: u64 = 700;

/// `look` as a small window over all of its parent, whose `corners` it has.
#[derive(IntoElement)]
pub(super) struct LittleWindow {
    pub(super) id: ElementId,
    pub(super) look: Rc<Look>,
    pub(super) corners: Corners<Pixels>,
}

impl RenderOnce for LittleWindow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let LittleWindow { id, look, corners } = self;
        let over = window.use_keyed_state((id.clone(), "over"), cx, |_, _| false);
        let written = *over.read(cx);
        let drawn = move |written: f32| {
            let look = look.clone();
            let paint = move |area, _: (), window: &mut Window, _: &mut App| {
                look.paint(area, corners, written, window);
            };
            canvas(|_, _, _| {}, paint).size_full()
        };
        let all = div().id(id.clone()).absolute().inset_0().on_hover(move |on, _, cx| {
            over.update(cx, |over, cx| {
                *over = *on;
                cx.notify();
            });
        });
        if written {
            let writes = motion::animation(cx, WRITES_MS, Curve::EASE_OUT);
            all.with_animation((id, "writes"), writes, move |all, d| all.child(drawn(d)))
                .into_any_element()
        } else {
            all.child(drawn(1.0)).into_any_element()
        }
    }
}

/// The title bar's height and the room between the parts, in a small window [`WIDE`] wide.
const BAR: f32 = 9.0;
const GAP: f32 = 3.0;
const WIDE: f32 = 108.0;
/// From one line of the terminal to the next, and how high its words are.
const LINE: f32 = 5.0;
const INK: f32 = 2.0;

/// Paints inside `area` with its round `corners`: a mask has straight ones only, so there it goes
/// line by line.
fn within(
    area: Bounds<Pixels>,
    corners: Corners<Pixels>,
    window: &mut Window,
    paint: impl Fn(&mut Window),
) {
    let (wide, high) = (f32::from(area.size.width), f32::from(area.size.height));
    let (top_left, top_right) = (f32::from(corners.top_left), f32::from(corners.top_right));
    let (low_left, low_right) = (f32::from(corners.bottom_left), f32::from(corners.bottom_right));
    let (top, low) = (top_left.max(top_right).ceil(), low_left.max(low_right).ceil());
    let mut band = |y: f32, tall: f32, left: f32, right: f32| {
        let bounds = Bounds {
            origin: area.origin + point(px(left), px(y)),
            size: size(px(wide - left - right), px(tall)),
        };
        window.with_content_mask(Some(ContentMask { bounds }), &paint);
    };
    band(top, high - top - low, 0.0, 0.0);
    for line in 0..top as usize {
        let y = line as f32;
        band(y, 1.0, cut_in(top_left, y), cut_in(top_right, y));
    }
    for line in 0..low as usize {
        let y = line as f32;
        band(high - 1.0 - y, 1.0, cut_in(low_left, y), cut_in(low_right, y));
    }
}

/// How far a corner of `radius` cuts into the line `y` away from its edge.
fn cut_in(radius: f32, y: f32) -> f32 {
    let up = (radius - y - 0.5).max(0.0);
    radius - (radius * radius - up * up).max(0.0).sqrt()
}

impl Look {
    /// The window over `area`, its terminal `written` so far (0 to 1).
    fn paint(
        &self,
        area: Bounds<Pixels>,
        corners: Corners<Pixels>,
        written: f32,
        window: &mut Window,
    ) {
        let (c, style) = (&self.palette.chrome, &self.style);
        let device = window.scale_factor();
        // Whole pixels of the screen: lines this thin blur between two.
        let snap = move |v: f32| (v * device).round() / device;
        let (wide, high) = (f32::from(area.size.width), f32::from(area.size.height));
        let unit = (wide / WIDE).clamp(0.85, 1.5);
        let u = move |v: f32| snap(v * unit);
        let place = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: area.origin + point(px(x), px(y)),
            size: size(px(w.max(0.0)), px(h.max(0.0))),
        };
        // A corner that is `v` here in a theme that sets none.
        let round = |v: f32| px((v * unit * style.radius_scale()).min(9.0 * unit));
        let zero = px(0.0);

        match &self.ground {
            Some(ground) => ground.paint_all(area, corners, window),
            None => window.paint_quad(fill(area, hsla(c.ground)).corner_radii(corners)),
        }

        // The title bar: the search in its middle, what stands at its ends.
        let bar = place(0.0, 0.0, wide, u(BAR));
        if let Some(own) = &style.title_bar {
            paint_fill_of(own, bar, (area, corners), window);
        }
        let dash = |x: f32, y: f32, w: f32, colour: Hsla, window: &mut Window| {
            window.paint_quad(fill(place(x, y, w, u(INK)), colour).corner_radii(px(INK / 2.0)));
        };
        let middle = snap((u(BAR) - u(INK)) / 2.0);
        dash(u(5.0), middle, u(6.0), hsla(c.accent), window);
        dash(u(13.0), middle, u(4.0), hsla(c.text_faint), window);
        dash(wide - u(9.0), middle, u(4.0), hsla(c.text_dim), window);
        let pill = place(snap(wide * 0.4), snap((u(BAR) - u(5.0)) / 2.0), snap(wide * 0.3), u(5.0));
        window.paint_quad(fill(pill, hsla(c.button())).corner_radii(round(3.0)));

        // The sidebar: a project with three agents in its box, another one under it.
        let (top, bottom) = (u(BAR), high - u(GAP));
        let side_w = snap(wide * 0.31);
        let side = place(u(GAP), top, side_w, bottom - top);
        window.paint_quad(fill(side, hsla(c.bg)).corner_radii(round(4.0)));
        if let Some(own) = &style.sidebar {
            paint_fill(own, side, Corners::all(round(4.0)), window);
        }
        let (row, pad) = (u(6.0), u(2.0));
        let (left, inner) = (u(GAP) + pad, side_w - pad * 2.0);
        let project = place(left, top + u(4.0), inner, row * 4.0 + u(2.0));
        let raised = if style.sidebar.is_some() { c.box_on_fill() } else { c.box_ground() };
        window.paint_quad(fill(project, hsla(raised)).corner_radii(round(3.0)));
        let first = top + u(4.0) + u(1.0);
        let words = |i: f32| snap(first + row * i + (row - u(INK)) / 2.0);
        dash(left + u(3.0), words(0.0), inner * 0.62, hsla(c.text), window);
        let chosen = style.active_tab.unwrap_or(c.bg_active);
        let here = place(left + u(1.0), first + row * 2.0, inner - u(2.0), row);
        window.paint_quad(fill(here, hsla(chosen)).corner_radii(round(2.0)));
        for (i, (state, long)) in [(0, 0.5), (1, 0.58), (2, 0.42)].into_iter().enumerate() {
            let y = words(i as f32 + 1.0);
            let dot = place(left + u(3.0), y - snap(1.0), u(INK) + snap(2.0), u(INK) + snap(2.0));
            window.paint_quad(fill(dot, hsla(c.states[state])).corner_radii(px(2.0)));
            let ink = if state == 1 { c.text } else { c.text_dim };
            dash(left + u(8.0), y, (inner - u(12.0)) * (long + 0.3), hsla(ink), window);
        }
        for (i, long) in [(5.0, 0.55), (6.0, 0.4)] {
            let y = words(i) + u(2.0);
            if y + u(4.0) < bottom {
                dash(left + u(3.0), y, inner * long, hsla(c.text_faint), window);
            }
        }

        // The pane in use, on the ground.
        let x = u(GAP) + side_w + u(GAP);
        let pane = place(x, top, wide - x - u(GAP), bottom - top);
        let radius = Corners::all(round(4.0));
        if let Some(glow) = style.glow.filter(|glow| *glow > 0.0) {
            let light = gpui::BoxShadow {
                color: hsla(c.border_active.with_alpha(glow)),
                offset: Default::default(),
                blur_radius: px(6.0 * unit),
                spread_radius: zero,
                inset: false,
            };
            within(area, corners, window, |window| {
                window.paint_drop_shadows(pane, radius, std::slice::from_ref(&light));
            });
        }
        let ink = |colour: Rgb| Rgba::hex(colour.to_hex());
        let term = &self.palette.terminal;
        window.paint_quad(fill(pane, hsla(ink(term.background))).corner_radii(radius));
        let head = Bounds { size: size(pane.size.width, px(u(7.0))), ..pane };
        paint_fill_of(&Fill::Colour(c.bg), head, (pane, radius), window);
        if let Some(own) = &style.pane_header {
            paint_fill_of(own, head, (pane, radius), window);
        }
        let head_y = top + snap((u(7.0) - u(INK)) / 2.0);
        dash(x + u(4.0), head_y, u(16.0), hsla(c.text), window);
        dash(wide - u(GAP) - u(7.0), head_y, u(3.0), hsla(c.states[1]), window);

        self.write(place, u, (x, top + u(7.0), wide - u(GAP), bottom), written, window);

        let line = px(style.border_width.map_or(1.0, |wide| wide.clamp(1.0, 2.0)));
        let frame = gpui::outline(pane, hsla(c.active_frame()), gpui::BorderStyle::Solid);
        window.paint_quad(frame.corner_radii(radius).border_widths(line));
    }

    /// The terminal's lines, as far as they are `written`: a question, code, a change, and the
    /// cursor behind the last word.
    fn write(
        &self,
        place: impl Fn(f32, f32, f32, f32) -> Bounds<Pixels>,
        u: impl Fn(f32) -> f32,
        (left, top, right, bottom): (f32, f32, f32, f32),
        written: f32,
        window: &mut Window,
    ) {
        let (c, term) = (&self.palette.chrome, &self.palette.terminal);
        let ink = |colour: Rgb| Rgba::hex(colour.to_hex());
        let ansi = |i: usize| ink(term.ansi[i]);
        let code = |kind: Kind| self.palette.syntax_colour(kind);
        let words = ink(term.foreground);
        let lines: [Line; 8] = [
            (None, &[(3.0, c.accent), (15.0, words), (9.0, words)]),
            (None, &[(4.0, ansi(2)), (19.0, ansi(8))]),
            (None, &[(8.0, code(Kind::Keyword)), (12.0, code(Kind::Function)), (9.0, words)]),
            (None, &[(5.0, code(Kind::Variable)), (16.0, code(Kind::String))]),
            (Some(c.danger), &[(3.0, c.danger), (17.0, words)]),
            (Some(c.added), &[(3.0, c.added), (11.0, words), (12.0, code(Kind::Number))]),
            (None, &[(9.0, ansi(4)), (6.0, ansi(5)), (10.0, ansi(6))]),
            (None, &[(3.0, c.accent)]),
        ];
        let step = u(LINE);
        let room = ((bottom - top - u(4.0)) / step) as usize;
        // Where not all of them fit, the last one with the cursor still stands.
        let skip = lines.len().saturating_sub(room.max(1));
        let kept = lines.len() - 1 - skip;
        let lines = lines[..kept].iter().chain(&lines[lines.len() - 1..]);
        let long = |line: &[(f32, Rgba)]| line.iter().map(|(w, _)| w + 2.0).sum::<f32>();
        let all: f32 = lines.clone().map(|(_, line)| long(line)).sum();
        let mut left_to_write = all * written;
        let mut cursor = (left + u(4.0), top + u(4.0));
        for (i, (ground, line)) in lines.enumerate() {
            if left_to_write <= 0.0 {
                break;
            }
            let y = top + u(4.0) + step * i as f32;
            if let Some(ground) = ground {
                let band = place(left, y - u(1.5), right - left, step);
                window.paint_quad(fill(band, hsla(ground.with_alpha(0.16))));
            }
            let mut x = left + u(4.0);
            for (wide, colour) in *line {
                let shown = wide.min(left_to_write.max(0.0));
                let end = (x + u(shown)).min(right - u(3.0));
                if end > x {
                    let word = fill(place(x, y, end - x, u(INK)), hsla(*colour));
                    window.paint_quad(word.corner_radii(px(INK / 2.0)));
                    x = end + u(2.0);
                    cursor = (x, y);
                }
                left_to_write -= wide + 2.0;
            }
        }
        let block = place(cursor.0, cursor.1 - u(1.0), u(2.5), u(4.0));
        window.paint_quad(fill(block, hsla(ink(term.cursor))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_corner_cuts_in_only_near_its_edge() {
        assert_eq!(cut_in(0.0, 0.0), 0.0);
        assert_eq!(cut_in(8.0, 8.0), 0.0);
        let cuts: Vec<f32> = (0..8).map(|y| cut_in(8.0, y as f32)).collect();
        assert!(cuts.windows(2).all(|pair| pair[0] > pair[1]), "{cuts:?}");
        assert!(cuts[0] > 4.0 && cuts[0] < 8.0, "{cuts:?}");
    }
}
