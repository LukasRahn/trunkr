//! The office scene (Electron's `src/renderer/office/office-scene.ts` at 1d9af70f): an isometric
//! pixel-art building drawn entirely in code, one room per workspace, every pane a little figure
//! acting out its Pulse status.
//!
//! The scene is drawn at 1x into a [`Canvas`] whose size follows the number of rooms; the window
//! shows it at a whole-number scale (crisp pixels) and draws the name tags and room plates over
//! it at screen resolution. A tile (i, j) projects to x = (i - j) * TW/2, y = (i + j) * TH/2;
//! height is a plain upward offset. Painter's order is by i + j. Animation is a tick (four a
//! second), not frame time: pixel art reads best when it moves in steps.

use std::collections::{HashMap, HashSet};

use crate::canvas::{Canvas, Col, hex, js_round, rgba};
use crate::layout::{
    Along, BOARD_SPOT, Daylight, EASEL, Pt2, ROOM_GAP, ROOM_H_MIN, ROOM_W, Seat, TABLE,
    TABLE_RUG_R, assign_stable, daylight, layout_rooms, look_index, table_seats,
};
use crate::{Action, Agent, Room};

const TW: f32 = 64.0;
const TH: f32 = 32.0;
const WALL_H: f32 = 100.0;
const MARGIN: f32 = 24.0;
/// Room for the room plates above the first wall corner.
const TOP_ROOM: f32 = 36.0;
/// The floor's visible thickness below its front edges.
const SLAB: f32 = 12.0;
/// The low partitions between rooms.
const PART_H: f32 = 34.0;

type Pt = (f32, f32);

mod c {
    use crate::canvas::{Col, hex, rgba};

    pub const BG: Col = hex(0x0b0b10);
    pub const FLOOR_A: u32 = 0x4a4f63;
    pub const FLOOR_B: u32 = 0x525872;
    pub const FLOOR_LINE: Col = hex(0x41465a);
    pub const FLOOR_EDGE: Col = hex(0x5e6480);
    pub const CORRIDOR_A: Col = hex(0x3a3e4e);
    pub const CORRIDOR_B: Col = hex(0x40455a);
    pub const PART_TOP: u32 = 0xcbc6dc;
    pub const SLAB_L: Col = hex(0x1f2130);
    pub const SLAB_R: Col = hex(0x161822);
    pub const WALL_L: Col = hex(0xb7b2ca);
    pub const WALL_R: Col = hex(0xcdc8dd);
    pub const WALL_LOW_L: Col = hex(0xa59fbb);
    pub const WALL_LOW_R: Col = hex(0xbcb6cf);
    pub const WALL_TOP: Col = hex(0x5c5772);
    pub const WALL_LINE: Col = hex(0x8d879f);
    pub const BASE: Col = hex(0x8b859d);
    pub const BASE_DARK: Col = hex(0x6f6985);
    pub const FRAME: Col = hex(0xf4f3f9);
    pub const FRAME_SHADE: Col = hex(0xd9d7e4);
    pub const GLASS_TOP: Col = hex(0xa9d5ef);
    pub const GLASS_BOTTOM: Col = hex(0x7cbbe3);
    pub const GLASS_LIGHT: Col = hex(0xe0f2fb);
    pub const SILL: Col = hex(0xe6e4ee);
    pub const SHADOW: Col = rgba(0, 0, 0, 0.28);
    pub const OUTLINE: Col = hex(0x1b1b24);
    pub const DESK_TOP: Col = hex(0x9a7a5e);
    pub const DESK_TOP_LIGHT: Col = hex(0xad8c6c);
    pub const DESK_L: Col = hex(0x6f5442);
    pub const DESK_R: Col = hex(0x583f30);
    pub const DESK_EDGE: Col = hex(0x3f2d22);
    pub const CHAIR_SEAT: Col = hex(0x363950);
    pub const CHAIR_SEAT_LIGHT: Col = hex(0x43475f);
    pub const CHAIR_BACK: Col = hex(0x2c2f42);
    pub const CHAIR_BASE: Col = hex(0x1f2130);
    pub const CHAIR_WHEEL: Col = hex(0x3d4158);
    pub const BEZEL: Col = hex(0x1f2130);
    pub const BEZEL_LIGHT: Col = hex(0x3a3e55);
    pub const KEYBOARD: Col = hex(0x2a2d3d);
    pub const KEYBOARD_KEY: Col = hex(0x3b3f55);
    pub const POT: Col = hex(0x8c5c3e);
    pub const POT_LIGHT: Col = hex(0xa26f4c);
    pub const POT_DARK: Col = hex(0x6b4530);
    pub const LEAF: Col = hex(0x3f9a55);
    pub const LEAF_DARK: Col = hex(0x2e7a42);
    pub const LEAF_LIGHT: Col = hex(0x5ab86f);
    pub const TABLE: Col = hex(0xb08a62);
    pub const TABLE_LIGHT: Col = hex(0xc29b72);
    pub const TABLE_RIM: Col = hex(0x8a6a48);
    pub const TABLE_LEG: Col = hex(0x6a4e34);
    pub const BOARD: Col = hex(0xf6f6fa);
    pub const BOARD_FRAME: Col = hex(0x9a9aab);
    pub const CABINET: Col = hex(0x767b8a);
    pub const CABINET_L: Col = hex(0x5e6371);
    pub const CABINET_R: Col = hex(0x4c505c);
    pub const CABINET_HANDLE: Col = hex(0xd3d7e0);
    pub const SOFA: Col = hex(0x5d71ab);
    pub const SOFA_L: Col = hex(0x4b5b8f);
    pub const SOFA_R: Col = hex(0x3c4873);
    pub const SOFA_CUSHION: Col = hex(0x6f83bd);
    pub const MACHINE: Col = hex(0x30323f);
    pub const MACHINE_L: Col = hex(0x252732);
    pub const MACHINE_R: Col = hex(0x1d1f28);
    pub const SKIN: Col = hex(0xefc39a);
    pub const SKIN_SHADE: Col = hex(0xd9a67e);
    pub const PANTS: Col = hex(0x2f3242);
    pub const PANTS_SHADE: Col = hex(0x262837);
    pub const SHOES: Col = hex(0x1e1f2a);
    pub const INK: Col = hex(0x1a1a22);
    pub const PAPER: Col = hex(0xf7f7fa);
    pub const PAPER_LINE: Col = hex(0xc9c9d4);
    pub const CUP: Col = hex(0xf2f2f4);
    pub const CUP_SHADE: Col = hex(0xd6d6dc);
    pub const SIGN: Col = hex(0xe0863a);
    pub const SIGN_LIGHT: Col = hex(0xf0a868);
    pub const BOX: Col = hex(0xa6773f);
    pub const BOX_DARK: Col = hex(0x7d5a2e);
    pub const BOX_LIGHT: Col = hex(0xbf8f52);
}

const SHIRTS: [(u32, u32); 8] = [
    (0xd95f5f, 0xb34a4a),
    (0x5f8fd9, 0x4a72b3),
    (0x5fbf7a, 0x4a9a60),
    (0xd9b05f, 0xb3904a),
    (0xb07fd9, 0x8f63b3),
    (0x5fc3c3, 0x4a9f9f),
    (0xe08a5a, 0xb86f47),
    (0x8ad95f, 0x6fb34a),
];
const HAIRS: [u32; 7] = [0x2a1f1a, 0x5a3a22, 0xc9a15a, 0x1d1d24, 0x8a4b2a, 0xe6d7b8, 0x3b2a4a];

/// The room drawn when no tab is open.
const NO_ROOM_NAME: &str = "No workspace open";
const NO_ROOM_COLOR: u32 = 0x3a3a4a;

/// A canvas and the offset of the room being drawn: every [`Pen::px`] is relative to it.
struct Pen<'a> {
    c: &'a mut Canvas,
    ox: f32,
    oy: f32,
}

impl Pen<'_> {
    fn px(&self, i: f32, j: f32, h: f32) -> Pt {
        (self.ox + (i - j) * TW / 2.0, self.oy + (i + j) * TH / 2.0 - h)
    }

    fn poly(&mut self, pts: &[Pt], fill: Col) {
        self.c.poly(pts, fill);
    }

    fn line(&mut self, a: Pt, b: Pt, color: Col) {
        self.c.line(a, b, color, 1);
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Col) {
        self.c.rect(x, y, w, h, fill);
    }

    /// The same canvas, offset to the room whose corner is tile (oi, oj).
    fn at(&mut self, oi: f32, oj: f32) -> Pen<'_> {
        let (ox, oy) = self.px(oi, oj, 0.0);
        Pen { c: &mut *self.c, ox, oy }
    }

    /// A box standing on the floor (or on `base` above it): the two visible sides, then the top
    /// with a light rim on its far edges, and the outline where the two sides meet. `colours`
    /// are the top's, the left side's and the right side's.
    fn cube(
        &mut self,
        (i0, j0, di, dj, h): (f32, f32, f32, f32, f32),
        (top, left, right): (Col, Col, Col),
        base: f32,
        rim: Option<Col>,
    ) {
        let (i1, j1) = (i0 + di, j0 + dj);
        let (lo, hi) = (base, base + h);
        let p = |i, j, h| self.px(i, j, h);
        let left_face = [p(i0, j1, lo), p(i1, j1, lo), p(i1, j1, hi), p(i0, j1, hi)];
        let right_face = [p(i1, j0, lo), p(i1, j1, lo), p(i1, j1, hi), p(i1, j0, hi)];
        let top_face = [p(i0, j0, hi), p(i1, j0, hi), p(i1, j1, hi), p(i0, j1, hi)];
        let (corner_lo, corner_hi) = (p(i1, j1, lo), p(i1, j1, hi));
        self.poly(&left_face, left);
        self.poly(&right_face, right);
        self.poly(&top_face, top);
        if let Some(rim) = rim {
            self.line(top_face[0], top_face[1], rim);
            self.line(top_face[0], top_face[3], rim);
        }
        self.line(corner_lo, corner_hi, c::OUTLINE);
    }

    /// A soft diamond shadow under something standing at (i, j).
    fn shadow(&mut self, i: f32, j: f32, r: f32) {
        let pts = [
            self.px(i - r, j + 0.15, 0.0),
            self.px(i + 0.15, j - r, 0.0),
            self.px(i + r + 0.15, j, 0.0),
            self.px(i, j + r + 0.15, 0.0),
        ];
        self.poly(&pts, c::SHADOW);
    }

    fn diamond(&mut self, ci: f32, cj: f32, r: f32, fill: Col) {
        let pts = [
            self.px(ci - r, cj, 0.0),
            self.px(ci, cj - r, 0.0),
            self.px(ci + r, cj, 0.0),
            self.px(ci, cj + r, 0.0),
        ];
        self.poly(&pts, fill);
    }
}

// ---- icons and bubbles -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Q,
    Check,
    Gear,
    Globe,
    Excl,
    Pen,
    Book,
}

/// 7x7 bitmaps for the speech bubbles, row by row, drawn at 2x. `#` is ink.
fn icon_bits(icon: Icon) -> &'static str {
    match icon {
        Icon::Q => ".#####.#.....#.....#.....#.....#.............#...",
        Icon::Check => ".............#.....#.#...#...#.#.....#...........",
        Icon::Gear => "..#.#...#####.##.#.##.#...#.##.#.##.#####...#.#..",
        Icon::Globe => "..###...#.#.#.#..#..#########..#..#.#.#.#...###..",
        Icon::Excl => "...#......#......#......#......#.............#...",
        Icon::Pen => ".....##....##....##....##....##....##............",
        Icon::Book => ".......###.####.#.#.##.#.#.##.#.#.####.###.......",
    }
}

fn icon(p: &mut Pen, x: f32, y: f32, icon: Icon, color: Col, s: f32) {
    for (k, ch) in icon_bits(icon).bytes().enumerate() {
        if ch == b'#' {
            p.rect(x + (k % 7) as f32 * s, y + (k / 7) as f32 * s, s, s, color);
        }
    }
}

/// What a speech bubble holds: the thinking dots, or an icon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Says {
    Dots,
    Icon(Icon),
}

/// A speech bubble above a head; `y` is the top of the head.
fn bubble(p: &mut Pen, x: f32, y: f32, says: Says, tick: u64, color: Col) {
    let (w, h) = (26.0, 22.0);
    let bx = js_round(x - w / 2.0);
    let by = js_round(y - h - 10.0);
    // outline, then the fill inset by one, with the corners left open for a rounded look
    p.rect(bx + 2.0, by - 1.0, w - 4.0, h + 2.0, c::OUTLINE);
    p.rect(bx - 1.0, by + 2.0, w + 2.0, h - 4.0, c::OUTLINE);
    p.rect(bx, by + 1.0, w, h - 2.0, c::OUTLINE);
    p.rect(bx + 1.0, by, w - 2.0, h, c::OUTLINE);
    p.rect(bx + 2.0, by + 1.0, w - 4.0, h - 2.0, c::PAPER);
    p.rect(bx + 1.0, by + 2.0, w - 2.0, h - 4.0, c::PAPER);
    // tail
    p.rect(bx + 7.0, by + h, 6.0, 2.0, c::OUTLINE);
    p.rect(bx + 8.0, by + h + 2.0, 4.0, 2.0, c::OUTLINE);
    p.rect(bx + 9.0, by + h + 4.0, 2.0, 2.0, c::OUTLINE);
    p.rect(bx + 8.0, by + h - 1.0, 4.0, 2.0, c::PAPER);
    p.rect(bx + 9.0, by + h + 1.0, 2.0, 2.0, c::PAPER);
    match says {
        Says::Dots => {
            for d in 0..(tick % 3) + 1 {
                p.rect(bx + 5.0 + d as f32 * 6.0, by + 9.0, 4.0, 4.0, color);
            }
        }
        Says::Icon(i) => icon(p, bx + 6.0, by + 4.0, i, color, 2.0),
    }
}

// ---- figures ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Facing {
    Front,
    Back,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pose {
    Stand,
    Sit,
    Walk,
}

/// A figure's clothes and accessories, so a room of eight is not eight of the same figure.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    shirt: Col,
    shirt_shade: Col,
    hair: Col,
    glasses: bool,
    headphones: bool,
    long_hair: bool,
}

/// The look for an id: the same after every restart, whatever order the panes came up in.
/// Roughly one in four wears glasses, one in five headphones, two in five long hair.
fn look_for(id: &str) -> Look {
    let (shirt, shade) = SHIRTS[look_index(id, SHIRTS.len())];
    Look {
        shirt: hex(shirt),
        shirt_shade: hex(shade),
        hair: hex(HAIRS[look_index(&format!("{id}/hair"), HAIRS.len())]),
        glasses: look_index(&format!("{id}/glasses"), 4) == 0,
        headphones: look_index(&format!("{id}/phones"), 5) == 0,
        long_hair: look_index(&format!("{id}/long"), 5) < 2,
    }
}

#[derive(Clone, Copy)]
struct FigureOpts {
    facing: Facing,
    pose: Pose,
    /// 1, or 0.75 for the subagents at the table.
    scale: f32,
    tick: u64,
    action: Action,
    look: Look,
    /// Worn while working at a desk, never at the meeting table or the easel.
    headphones_on: bool,
}

/// What is drawn with hands at the keyboard.
fn busy_hands(a: Action) -> bool {
    matches!(a, Action::Type | Action::Shell | Action::Tool | Action::Web | Action::Terminal)
}

/// The rectangles of a figure, outlined together before they are filled.
struct Parts(Vec<(f32, f32, f32, f32, Col)>);

impl Parts {
    fn add(&mut self, x: f32, y: f32, w: f32, h: f32, c: Col) {
        self.0.push((x, y, w, h, c));
    }
}

/// The figure sprite, feet at (x, y): 16 wide, 38 tall at scale 1. An outline pass (every part
/// grown by a pixel) and then the fills, so it reads against any floor.
fn figure(p: &mut Pen, x: f32, y: f32, o: &FigureOpts) {
    let s = o.scale;
    let u = |n: f32| js_round(n * s);
    let (shirt, shade, hair) = (o.look.shirt, o.look.shirt_shade, o.look.hair);
    let t = o.tick;
    let act = o.action;
    let hop = if act == Action::Approval && t % 2 == 1 { u(4.0) } else { 0.0 };
    let fy = js_round(y) - hop;
    let cx = js_round(x);
    let leg_h = if o.pose == Pose::Sit { u(5.0) } else { u(9.0) };
    let body_y = fy - leg_h - u(14.0);
    let neck_y = body_y - u(2.0);
    let head_y = neck_y - u(12.0);
    let mut parts = Parts(Vec::new());

    // legs + shoes
    let stride = match o.pose {
        Pose::Walk if t.is_multiple_of(2) => u(2.0),
        Pose::Walk => -u(2.0),
        _ => 0.0,
    };
    parts.add(cx - u(6.0), fy - leg_h, u(5.0), leg_h, c::PANTS);
    let up = stride.max(0.0);
    parts.add(cx + u(1.0), fy - leg_h + up, u(5.0), leg_h - up, c::PANTS_SHADE);
    let back_shoe = if stride < 0.0 { -u(1.0) } else { 0.0 };
    parts.add(cx - u(6.0) + back_shoe, fy - u(2.0), u(5.0), u(2.0), c::SHOES);
    let front_shoe = if stride > 0.0 { u(1.0) } else { 0.0 };
    parts.add(cx + u(1.0) + front_shoe, fy - u(2.0), u(5.0), u(2.0), c::SHOES);
    // body, with the shaded side on the right
    let lean = if act == Action::Done { u(2.0) } else { 0.0 };
    parts.add(cx - u(8.0), body_y + lean, u(16.0), u(14.0), shirt);
    parts.add(cx + u(5.0), body_y + lean, u(3.0), u(14.0), shade);
    if o.facing == Facing::Front {
        // the collar
        parts.add(cx - u(2.0), body_y + lean, u(4.0), u(2.0), shade);
    }

    let (arm_l, arm_r) = (cx - u(12.0), cx + u(8.0));
    // an arm and its hand
    let arm = |parts: &mut Parts, ax: f32, ay: f32, h: f32, col: Col| {
        parts.add(ax, ay, u(4.0), h, col);
        parts.add(ax, ay + h, u(4.0), u(3.0), c::SKIN);
    };
    let slow = if act == Action::Terminal { t / 2 } else { t };
    if busy_hands(act) {
        let a = if slow.is_multiple_of(2) { u(1.0) } else { 0.0 };
        arm(&mut parts, arm_l, body_y + u(1.0) + a, u(9.0), shirt);
        arm(&mut parts, arm_r, body_y + u(1.0) + (u(1.0) - a), u(9.0), shade);
    } else if act == Action::Think {
        arm(&mut parts, arm_l, body_y + u(1.0), u(10.0), shirt);
        // a hand up at the chin
        arm(&mut parts, arm_r, body_y - u(6.0), u(9.0), shade);
    } else if act == Action::Wave {
        arm(&mut parts, arm_l, body_y + u(1.0), u(10.0), shirt);
        let up = if t.is_multiple_of(2) { 0.0 } else { u(2.0) };
        parts.add(arm_r + up, head_y - u(10.0) + up, u(4.0), u(16.0), shade);
        parts.add(arm_r + up, head_y - u(13.0) + up, u(4.0), u(3.0), c::SKIN);
    } else if act == Action::Approval {
        parts.add(arm_l, head_y - u(6.0), u(4.0), u(16.0), shirt);
        parts.add(arm_r, head_y - u(6.0), u(4.0), u(16.0), shade);
    } else if act == Action::Whiteboard {
        arm(&mut parts, arm_l, body_y + u(1.0), u(10.0), shirt);
        let dx = if t % 4 < 2 { 0.0 } else { u(2.0) };
        parts.add(arm_r + dx, head_y - u(4.0), u(4.0), u(14.0), shade);
        parts.add(arm_r + dx, head_y - u(7.0), u(4.0), u(3.0), c::SKIN);
        // the marker
        parts.add(arm_r + dx + u(1.0), head_y - u(11.0), u(2.0), u(4.0), c::INK);
    } else if act == Action::Read {
        parts.add(arm_l, body_y + u(2.0), u(4.0), u(7.0), shirt);
        parts.add(arm_r, body_y + u(2.0), u(4.0), u(7.0), shade);
        parts.add(cx - u(12.0), body_y - u(2.0), u(24.0), u(10.0), c::PAPER);
        parts.add(cx - u(10.0), body_y, u(20.0), u(1.0), c::PAPER_LINE);
        parts.add(cx - u(10.0), body_y + u(3.0), u(20.0), u(1.0), c::PAPER_LINE);
        parts.add(cx - u(10.0), body_y + u(6.0), u(14.0), u(1.0), c::PAPER_LINE);
    } else if act == Action::Archive {
        parts.add(arm_l, body_y + u(2.0), u(4.0), u(7.0), shirt);
        parts.add(arm_r, body_y + u(2.0), u(4.0), u(7.0), shade);
        parts.add(cx - u(10.0), body_y - u(4.0), u(20.0), u(12.0), c::BOX);
        parts.add(cx - u(10.0), body_y - u(4.0), u(20.0), u(2.0), c::BOX_LIGHT);
        parts.add(cx - u(10.0), body_y + u(6.0), u(20.0), u(2.0), c::BOX_DARK);
    } else if act == Action::Done || (act == Action::Idle && t % 10 < 3) {
        arm(&mut parts, arm_l, body_y + u(1.0), u(10.0), shirt);
        parts.add(arm_r, body_y - u(4.0), u(4.0), u(9.0), shade);
        parts.add(arm_r, body_y - u(6.0), u(4.0), u(3.0), c::SKIN);
        // the cup
        parts.add(arm_r + u(2.0), body_y - u(10.0), u(6.0), u(6.0), c::CUP);
        parts.add(arm_r + u(8.0), body_y - u(8.0), u(2.0), u(2.0), c::CUP);
        parts.add(arm_r + u(2.0), body_y - u(5.0), u(6.0), u(1.0), c::CUP_SHADE);
    } else {
        arm(&mut parts, arm_l, body_y + u(1.0), u(10.0), shirt);
        arm(&mut parts, arm_r, body_y + u(1.0), u(10.0), shade);
    }
    // neck + head
    parts.add(cx - u(2.0), neck_y, u(4.0), u(2.0), c::SKIN_SHADE);
    let tilt = if act == Action::Think && t % 4 < 2 { u(1.0) } else { 0.0 };
    let hx = cx - u(6.0) + tilt;
    parts.add(hx, head_y, u(12.0), u(12.0), c::SKIN);
    parts.add(hx, head_y + u(10.0), u(12.0), u(2.0), c::SKIN_SHADE);
    if o.headphones_on {
        // the band over the hair and a cup at each ear, outlined with the rest
        let phones = hex(0x2b2b36);
        parts.add(hx - u(1.0), head_y - u(2.0), u(14.0), u(1.0), phones);
        parts.add(hx - u(2.0), head_y + u(4.0), u(2.0), u(4.0), phones);
        parts.add(hx + u(12.0), head_y + u(4.0), u(2.0), u(4.0), phones);
    }
    let lock = if o.look.long_hair { u(8.0) } else { u(3.0) };
    if o.facing == Facing::Back {
        let h = if o.look.long_hair { u(14.0) } else { u(10.0) };
        parts.add(hx - u(1.0), head_y - u(1.0), u(14.0), h, hair);
    } else {
        parts.add(hx - u(1.0), head_y - u(1.0), u(14.0), u(4.0), hair);
        parts.add(hx - u(1.0), head_y + u(3.0), u(2.0), lock, hair);
        parts.add(hx + u(11.0), head_y + u(3.0), u(2.0), lock, hair);
        let glance = if act == Action::Meeting && t % 12 >= 6 { u(1.0) } else { 0.0 };
        parts.add(hx + u(3.0) + glance, head_y + u(5.0), u(2.0), u(2.0), c::INK);
        parts.add(hx + u(7.0) + glance, head_y + u(5.0), u(2.0), u(2.0), c::INK);
        // a mouth
        parts.add(hx + u(5.0), head_y + u(9.0), u(2.0), u(1.0), c::SKIN_SHADE);
    }

    for &(x, y, w, h, _) in &parts.0 {
        p.rect(x - 1.0, y - 1.0, w + 2.0, h + 2.0, c::OUTLINE);
    }
    for &(x, y, w, h, col) in &parts.0 {
        p.rect(x, y, w, h, col);
    }

    // details WITHOUT an outline: glasses, and the steam off a finished agent's coffee
    if o.facing == Facing::Front && o.look.glasses {
        let g = hex(0xe9e9f2);
        for ex in [hx + u(2.0), hx + u(6.0)] {
            p.rect(ex, head_y + u(4.0), u(4.0), 1.0, g);
            p.rect(ex, head_y + u(7.0), u(4.0), 1.0, g);
            p.rect(ex, head_y + u(4.0), 1.0, u(4.0), g);
            p.rect(ex + u(4.0) - 1.0, head_y + u(4.0), 1.0, u(4.0), g);
        }
        p.rect(hx + u(6.0) - 1.0, head_y + u(5.0), 2.0, 1.0, g);
    }
    if act == Action::Done {
        for k in 0..3u64 {
            let rise = ((t + k * 2) % 4) as f32 * u(1.0);
            let x = arm_r + u(3.0) + k as f32 * u(2.0);
            p.rect(x, body_y - u(13.0) - rise, 1.0, u(2.0), rgba(236, 236, 244, 0.75));
        }
    }
    if act == Action::Approval {
        let sy = head_y - u(24.0);
        p.rect(cx - u(13.0), sy - 1.0, u(26.0), u(16.0) + 2.0, c::OUTLINE);
        p.rect(cx - u(12.0), sy, u(24.0), u(16.0), c::SIGN);
        p.rect(cx - u(12.0), sy, u(24.0), u(2.0), c::SIGN_LIGHT);
        icon(p, cx - u(7.0), sy + u(1.0), Icon::Excl, c::INK, u(2.0));
    }
}

// ---- furniture -------------------------------------------------------------------------------

/// The monitor: an upright 26x20 on a stand, with its contents by action.
fn monitor(p: &mut Pen, x: f32, y: f32, action: Action, tick: u64) {
    p.rect(x - 7.0, y - 2.0, 14.0, 2.0, c::BEZEL_LIGHT);
    p.rect(x - 2.0, y - 6.0, 4.0, 4.0, c::BEZEL_LIGHT);
    p.rect(x - 14.0, y - 27.0, 28.0, 22.0, c::OUTLINE);
    p.rect(x - 13.0, y - 26.0, 26.0, 20.0, c::BEZEL);
    p.rect(x - 13.0, y - 26.0, 26.0, 2.0, c::BEZEL_LIGHT);
    p.rect(x - 13.0, y - 26.0, 2.0, 20.0, c::BEZEL_LIGHT);
    let (sx, sy) = (x - 11.0, y - 24.0);
    let scroll = (tick % 3) as usize;
    let lines = |p: &mut Pen, bg: u32, colors: &[u32], widths: &[f32]| {
        p.rect(sx, sy, 22.0, 15.0, hex(bg));
        for r in 0..6 {
            let w = widths[(r + scroll) % widths.len()];
            p.rect(sx + 2.0, sy + 2.0 + r as f32 * 2.0, w, 1.0, hex(colors[r % colors.len()]));
        }
    };
    match action {
        Action::Type => {
            let colors = [0x6fb3e8, 0xd9b06c, 0x8ad95f, 0xc68fe6];
            lines(p, 0x1d2333, &colors, &[12.0, 8.0, 16.0, 6.0, 10.0, 14.0]);
        }
        Action::Shell | Action::Terminal => {
            lines(p, 0x0a0f0b, &[0x5fd07a], &[10.0, 6.0, 16.0, 4.0, 12.0, 8.0]);
        }
        Action::Read => {
            p.rect(sx, sy, 22.0, 15.0, hex(0xeef0f4));
            for r in 0..5 {
                let w = if r == 4 { 8.0 } else { 14.0 };
                p.rect(sx + 3.0, sy + 2.0 + r as f32 * 2.0, w, 1.0, hex(0x8a8f9c));
            }
        }
        Action::Web => {
            p.rect(sx, sy, 22.0, 15.0, hex(0x1d4f8a));
            p.rect(sx + 7.0, sy + 2.0, 8.0, 11.0, hex(0x7fc4f0));
            p.rect(sx + 4.0, sy + 4.0, 14.0, 7.0, hex(0x7fc4f0));
            p.rect(sx + 9.0, sy + 4.0, 4.0, 7.0, hex(0x1d4f8a));
            p.rect(sx + 4.0, sy + 7.0, 14.0, 1.0, hex(0x1d4f8a));
        }
        Action::Tool => {
            p.rect(sx, sy, 22.0, 15.0, hex(0x1d2333));
            p.rect(sx + 2.0, sy + 2.0, 18.0, 2.0, hex(0x6fb3e8));
            p.rect(sx + 2.0, sy + 6.0 + (tick % 3) as f32 * 2.0, 6.0, 2.0, hex(0xd9b06c));
            p.rect(sx + 10.0, sy + 6.0 + ((tick + 1) % 3) as f32 * 2.0, 4.0, 2.0, hex(0x8ad95f));
        }
        Action::Away => p.rect(sx, sy, 22.0, 15.0, hex(0x23242c)),
        _ => {
            p.rect(sx, sy, 22.0, 15.0, hex(0x161a24));
            p.rect(sx + 2.0, sy + 2.0, 8.0, 2.0, hex(0x3d4a63));
            if tick.is_multiple_of(2) {
                p.rect(sx + 2.0, sy + 6.0, 4.0, 2.0, hex(0x6fb3e8));
            }
        }
    }
}

/// An office chair at (i, j): base with wheels, seat, and a backrest on the camera side.
fn chair(p: &mut Pen, i: f32, j: f32, back: bool) {
    let (x, y) = p.px(i, j, 0.0);
    p.rect(x - 1.0, y - 9.0, 2.0, 8.0, c::CHAIR_BASE);
    p.rect(x - 9.0, y - 1.0, 18.0, 2.0, c::CHAIR_BASE);
    for wx in [-9.0, -4.0, 3.0, 8.0] {
        p.rect(x + wx, y, 2.0, 2.0, c::CHAIR_WHEEL);
    }
    p.rect(x - 11.0, y - 15.0, 22.0, 8.0, c::OUTLINE);
    p.rect(x - 10.0, y - 14.0, 20.0, 6.0, c::CHAIR_SEAT);
    p.rect(x - 10.0, y - 14.0, 20.0, 2.0, c::CHAIR_SEAT_LIGHT);
    if !back {
        return;
    }
    // the backrest sits toward the camera, so it covers the legs only
    p.rect(x - 11.0, y - 24.0, 22.0, 12.0, c::OUTLINE);
    p.rect(x - 10.0, y - 23.0, 20.0, 10.0, c::CHAIR_BACK);
    p.rect(x - 10.0, y - 23.0, 20.0, 2.0, c::CHAIR_SEAT_LIGHT);
}

/// A potted plant: a pot, a stem and pointed leaves fanning out, each an outlined diamond.
fn plant(p: &mut Pen, i: f32, j: f32) {
    p.shadow(i, j, 0.45);
    let pot = (c::POT_LIGHT, c::POT, c::POT_DARK);
    p.cube((i - 0.28, j - 0.28, 0.56, 0.56, 16.0), pot, 0.0, Some(c::POT_LIGHT));
    let (x, y) = p.px(i, j, 16.0);
    let top = y - 6.0;
    p.rect(x - 2.0, top - 14.0, 4.0, 16.0, c::OUTLINE);
    p.rect(x - 1.0, top - 13.0, 2.0, 14.0, c::LEAF_DARK);
    let mut leaf = |dx: f32, dy: f32, len: f32, wid: f32, col: Col, from: f32| {
        let n = dx.hypot(dy);
        let (ux, uy) = (dx / n, dy / n);
        let (mx, my) = (x + ux * len * 0.5, from + uy * len * 0.5);
        let pts = [
            (x, from),
            (mx - uy * wid, my + ux * wid),
            (x + ux * len, from + uy * len),
            (mx + uy * wid, my - ux * wid),
        ];
        p.c.outline(&pts, c::OUTLINE, 2);
        p.poly(&pts, col);
    };
    leaf(-1.0, 0.25, 20.0, 4.0, c::LEAF_DARK, top - 2.0);
    leaf(1.0, 0.25, 20.0, 4.0, c::LEAF_DARK, top - 2.0);
    leaf(-1.0, -0.45, 20.0, 4.0, c::LEAF, top - 8.0);
    leaf(1.0, -0.45, 20.0, 4.0, c::LEAF, top - 8.0);
    leaf(-0.45, -1.0, 18.0, 4.0, c::LEAF, top - 10.0);
    leaf(0.45, -1.0, 18.0, 4.0, c::LEAF_LIGHT, top - 10.0);
    leaf(0.0, -1.0, 16.0, 3.0, c::LEAF_LIGHT, top - 12.0);
}

fn desk(p: &mut Pen, i0: f32, j0: f32, along: Along, lamp: bool) {
    let (di, dj) = if along == Along::I { (2.0, 1.0) } else { (1.0, 2.0) };
    p.shadow(i0 + di / 2.0, j0 + dj / 2.0, 1.1);
    let wood = (c::DESK_TOP, c::DESK_L, c::DESK_R);
    p.cube((i0, j0, di, dj, 26.0), wood, 0.0, Some(c::DESK_TOP_LIGHT));
    // a desk lamp in the back corner, lit once the windows go dark
    let on_desk = |a: f32, b: f32| match along {
        Along::I => (i0 + a, j0 + b),
        Along::J => (i0 + b, j0 + a),
    };
    let (li, lj) = on_desk(0.25, 0.3);
    let (lx, ly) = p.px(li, lj, 26.0);
    if lamp {
        let (l, r) = ((lx - 16.0, ly + 2.0), (lx + 20.0, ly + 2.0));
        let glow = [l, (lx + 2.0, ly - 7.0), r, (lx + 2.0, ly + 11.0)];
        p.poly(&glow, hex(0xffd27a).faded(0.22));
    }
    p.rect(lx - 3.0, ly - 1.0, 6.0, 2.0, c::BEZEL_LIGHT);
    p.rect(lx - 1.0, ly - 14.0, 2.0, 13.0, c::BEZEL_LIGHT);
    p.rect(lx - 6.0, ly - 18.0, 12.0, 5.0, hex(if lamp { 0xffc65c } else { 0x4a4e62 }));
    p.rect(lx - 6.0, ly - 18.0, 12.0, 1.0, hex(if lamp { 0xffe2a0 } else { 0x5c6076 }));
    if lamp {
        p.rect(lx - 4.0, ly - 13.0, 8.0, 1.0, hex(0xfff2c8));
    }
    // a dark kick line where the top overhangs
    let (a, b) = (p.px(i0, j0 + dj, 24.0), p.px(i0 + di, j0 + dj, 24.0));
    p.line(a, b, c::DESK_EDGE);
    let (a, b) = (p.px(i0 + di, j0, 24.0), p.px(i0 + di, j0 + dj, 24.0));
    p.line(a, b, c::DESK_EDGE);
    // keyboard in front of the monitor, a mug, a notepad
    let (ki, kj) = on_desk(1.0, 0.6);
    let kb = p.px(ki, kj, 26.0);
    p.rect(kb.0 - 10.0, kb.1 - 3.0, 20.0, 5.0, c::KEYBOARD);
    for k in 0..4 {
        p.rect(kb.0 - 8.0 + k as f32 * 4.0, kb.1 - 2.0, 2.0, 1.0, c::KEYBOARD_KEY);
    }
    let (mi, mj) = on_desk(1.75, 0.7);
    let mug = p.px(mi, mj, 26.0);
    p.rect(mug.0 - 3.0, mug.1 - 7.0, 6.0, 6.0, c::CUP);
    p.rect(mug.0 + 3.0, mug.1 - 5.0, 2.0, 2.0, c::CUP);
    p.rect(mug.0 - 3.0, mug.1 - 2.0, 6.0, 1.0, c::CUP_SHADE);
    let (pi, pj) = on_desk(0.35, 0.7);
    let pad = p.px(pi, pj, 26.0);
    p.rect(pad.0 - 6.0, pad.1 - 4.0, 12.0, 6.0, hex(0xe9e3cc));
    p.rect(pad.0 - 4.0, pad.1 - 2.0, 8.0, 1.0, c::PAPER_LINE);
}

fn round_table(p: &mut Pen, ci: f32, cj: f32, rug: Col, rug_edge: Col) {
    p.diamond(ci, cj, TABLE_RUG_R, rug_edge);
    p.diamond(ci, cj, 2.45, rug);
    p.diamond(ci, cj, 2.1, rug_edge);
    p.diamond(ci, cj, 1.9, rug);
    p.shadow(ci, cj, 1.3);
    let (r, h) = (1.3, 24.0);
    let ring = |p: &Pen, rad: f32, hh: f32| -> Vec<Pt> {
        (0..16)
            .map(|k| {
                let a = k as f32 / 16.0 * std::f32::consts::TAU;
                p.px(ci + a.cos() * rad, cj + a.sin() * rad, hh)
            })
            .collect()
    };
    let top = ring(p, r, h);
    let bottom = ring(p, r, h - 5.0);
    let mid_y = (top[0].1 + top[8].1) / 2.0;
    for (k, (&a, &b)) in top.iter().zip(top.iter().cycle().skip(1)).enumerate() {
        let (cc, d) = (bottom[(k + 1) % 16], bottom[k]);
        if (a.1 + b.1) / 2.0 > mid_y {
            p.poly(&[a, b, cc, d], if k < 8 { c::TABLE_LEG } else { c::TABLE_RIM });
        }
    }
    p.poly(&top, c::TABLE);
    let light = ring(p, r - 0.25, h);
    p.poly(&light, c::TABLE_LIGHT);
    let inner = ring(p, r - 0.6, h);
    p.poly(&inner, c::TABLE);
    let (lx, ly) = p.px(ci, cj, 0.0);
    p.rect(lx - 4.0, ly - 20.0, 8.0, 18.0, c::TABLE_LEG);
    p.rect(lx - 8.0, ly - 3.0, 16.0, 3.0, c::TABLE_LEG);
}

/// A flip chart on an easel: three legs and a board, with one more stroke on it each tick while
/// someone plans.
fn easel(p: &mut Pen, i: f32, j: f32, tick: u64, busy: bool) {
    p.shadow(i, j, 0.4);
    let (x, y) = p.px(i, j, 0.0);
    p.rect(x - 12.0, y - 30.0, 3.0, 30.0, c::OUTLINE);
    p.rect(x + 9.0, y - 30.0, 3.0, 30.0, c::OUTLINE);
    p.rect(x - 1.0, y - 26.0, 3.0, 26.0, c::OUTLINE);
    p.rect(x - 11.0, y - 30.0, 1.0, 29.0, c::BOARD_FRAME);
    p.rect(x + 10.0, y - 30.0, 1.0, 29.0, c::BOARD_FRAME);
    p.rect(x - 17.0, y - 70.0, 34.0, 44.0, c::OUTLINE);
    p.rect(x - 16.0, y - 69.0, 32.0, 42.0, c::BOARD_FRAME);
    p.rect(x - 14.0, y - 67.0, 28.0, 38.0, c::BOARD);
    p.rect(x - 16.0, y - 69.0, 32.0, 3.0, c::OUTLINE);
    // the sketch: boxes and arrows
    let strokes = if busy { 3 + (tick % 4) as usize } else { 3 };
    let colors = [0xd95f5f, 0x5f8fd9, 0x3a3a44, 0x5fbf7a, 0xd9b05f, 0xb07fd9];
    for (k, &col) in colors.iter().enumerate().take(strokes) {
        let bx = x - 12.0 + (k % 2) as f32 * 14.0;
        let by = y - 63.0 + (k / 2) as f32 * 12.0;
        p.rect(bx, by, 9.0, 6.0, hex(col));
        p.rect(bx + 2.0, by + 2.0, 5.0, 1.0, c::BOARD);
        if k.is_multiple_of(2) {
            p.rect(bx + 9.0, by + 3.0, 4.0, 1.0, c::INK);
        }
    }
}

/// What the glass shows by time of day: top, bottom, the light streak.
fn glass(light: Daylight) -> (Col, Col, Col) {
    match light {
        Daylight::Day => (c::GLASS_TOP, c::GLASS_BOTTOM, c::GLASS_LIGHT),
        Daylight::Evening => (hex(0xf0b072), hex(0xd9744f), hex(0xffd9a8)),
        Daylight::Night => (hex(0x242a4c), hex(0x151a33), hex(0x3a4270)),
    }
}

/// A window along the right-back wall (`on_i`) or the left-back one, from `from` to `to`.
fn window_on_wall(p: &mut Pen, on_i: bool, from: f32, to: f32, light: Daylight) {
    let at = |p: &Pen, t: f32, h: f32| if on_i { p.px(t, 0.0, h) } else { p.px(0.0, t, h) };
    let quad = |p: &mut Pen, t0: f32, t1: f32, h0: f32, h1: f32, col: Col| {
        let pts = [at(p, t0, h0), at(p, t1, h0), at(p, t1, h1), at(p, t0, h1)];
        p.poly(&pts, col);
    };
    let (top, bottom, streak) = glass(light);
    quad(p, from - 0.1, to + 0.1, 36.0, 84.0, c::FRAME);
    quad(p, from, to, 38.0, 82.0, top);
    quad(p, from, to, 38.0, 58.0, bottom);
    if light == Daylight::Night {
        for (dt, dh) in [(0.3, 70.0), (0.9, 76.0), (1.5, 66.0), (1.9, 74.0), (1.2, 46.0)] {
            let (sx, sy) = at(p, from + dt, dh);
            p.rect(sx, sy, 1.0, 1.0, hex(0xe8ecff));
        }
    }
    let mid = (from + to) / 2.0;
    quad(p, mid - 0.04, mid + 0.04, 38.0, 82.0, c::FRAME);
    quad(p, from, to, 59.0, 61.0, c::FRAME);
    let (a, b) = (at(p, from + 0.15, 62.0), at(p, from + 0.5, 62.0));
    let (cc, d) = (at(p, from + 0.35, 80.0), at(p, from + 0.1, 80.0));
    p.poly(&[a, b, cc, d], streak);
    // the sill
    quad(p, from - 0.15, to + 0.15, 36.0, 33.0, c::SILL);
    quad(p, from - 0.15, to + 0.15, 33.0, 32.0, c::FRAME_SHADE);
}

fn cabinet(p: &mut Pen, i: f32, j: f32, tick: u64, busy: bool) {
    p.shadow(i + 0.4, j + 0.5, 0.7);
    let cab = (c::CABINET, c::CABINET_L, c::CABINET_R);
    p.cube((i, j, 0.8, 1.0, 54.0), cab, 0.0, Some(hex(0x8b909f)));
    let (i1, j1) = (i + 0.8, j + 1.0);
    for k in 0..3 {
        let h = 10.0 + k as f32 * 15.0;
        let pts = [p.px(i1, j, h), p.px(i1, j1, h), p.px(i1, j1, h + 1.0), p.px(i1, j, h + 1.0)];
        p.poly(&pts, c::CABINET_L);
        let (hx, hy) = p.px(i + 0.8, j + 0.5, h + 7.0);
        p.rect(hx - 4.0, hy, 8.0, 2.0, c::CABINET_HANDLE);
    }
    if busy && tick % 4 < 2 {
        p.cube((i + 0.8, j + 0.1, 0.4, 0.8, 10.0), cab, 28.0, None);
    }
}

fn sofa(p: &mut Pen, i: f32, j: f32) {
    let s = (c::SOFA, c::SOFA_L, c::SOFA_R);
    let cushion = (c::SOFA_CUSHION, c::SOFA_L, c::SOFA_R);
    p.shadow(i + 1.0, j + 0.45, 1.1);
    p.cube((i, j, 2.0, 0.9, 14.0), s, 0.0, None);
    p.cube((i + 0.05, j + 0.1, 0.9, 0.7, 4.0), cushion, 14.0, None);
    p.cube((i + 1.05, j + 0.1, 0.9, 0.7, 4.0), cushion, 14.0, None);
    p.cube((i, j, 2.0, 0.25, 26.0), s, 0.0, None);
    p.cube((i - 0.05, j, 0.25, 0.9, 20.0), s, 0.0, None);
    p.cube((i + 1.8, j, 0.25, 0.9, 20.0), s, 0.0, None);
}

fn coffee_machine(p: &mut Pen, i: f32, j: f32, tick: u64) {
    p.shadow(i + 0.35, j + 0.35, 0.5);
    let m = (c::MACHINE, c::MACHINE_L, c::MACHINE_R);
    p.cube((i, j, 0.7, 0.7, 28.0), m, 0.0, Some(hex(0x454859)));
    let (x, y) = p.px(i + 0.7, j + 0.35, 18.0);
    let light = if tick.is_multiple_of(2) { 0xd95f5f } else { 0x5fbf7a };
    p.rect(x - 2.0, y - 4.0, 6.0, 4.0, hex(light));
    p.rect(x - 3.0, y + 2.0, 8.0, 2.0, c::BEZEL_LIGHT);
    let (cx, cy) = p.px(i + 0.9, j + 0.35, 0.0);
    p.rect(cx - 4.0, cy - 8.0, 6.0, 6.0, c::CUP);
    p.rect(cx + 2.0, cy - 6.0, 2.0, 2.0, c::CUP);
}

// ---- room layout -----------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Placement {
    at: Pt2,
    facing: Facing,
    pose: Pose,
    seat: Option<Seat>,
}

fn facing_table(p: Pt2) -> Facing {
    if p.i + p.j < TABLE.i + TABLE.j { Facing::Front } else { Facing::Back }
}

/// Where each agent of a room stands or sits by what it does.
fn place(
    room: &Room,
    seat_of: impl Fn(&str) -> Option<Seat>,
    room_h: f32,
) -> HashMap<String, Placement> {
    let seats = table_seats();
    let cabinet_spot = Pt2 { i: 1.9, j: room_h - 1.5 };
    let (mut table_seat, mut board_queue, mut cabinet_queue) = (0, 0.0, 0.0);
    let mut out = HashMap::new();
    for (idx, a) in room.agents.iter().enumerate() {
        let seat = seat_of(a.id.as_str());
        let home = seat.map_or(Pt2 { i: 4.0 + idx as f32 * 1.2, j: room_h - 1.2 }, |s| s.at);
        let (at, facing, pose) = match a.action {
            Action::Meeting => {
                let s = seats[table_seat % seats.len()];
                table_seat += 1;
                (s, facing_table(s), Pose::Sit)
            }
            Action::Whiteboard => {
                let (di, dj) = (board_queue * 0.9, board_queue * 0.35);
                board_queue += 1.0;
                (Pt2 { i: BOARD_SPOT.i + di, j: BOARD_SPOT.j + dj }, Facing::Back, Pose::Stand)
            }
            Action::Archive => {
                let at = Pt2 { i: cabinet_spot.i + cabinet_queue * 0.8, j: cabinet_spot.j };
                cabinet_queue += 1.0;
                (at, Facing::Back, Pose::Stand)
            }
            Action::Wave | Action::Approval => {
                let at = match seat {
                    Some(s) if s.desk.along == Along::J => Pt2 { i: home.i, j: home.j + 0.7 },
                    Some(_) => Pt2 { i: home.i + 0.7, j: home.j },
                    None => home,
                };
                (at, Facing::Front, Pose::Stand)
            }
            Action::Away => (home, Facing::Back, Pose::Sit),
            _ if seat.is_some() => (home, Facing::Back, Pose::Sit),
            _ => (home, Facing::Front, Pose::Stand),
        };
        out.insert(a.id.clone(), Placement { at, facing, pose, seat });
    }
    out
}

fn darker(rgb: u32, f: f32) -> u32 {
    let ch = |shift: u32| (js_round(((rgb >> shift) & 255) as f32 * f) as u32) << shift;
    ch(16) | ch(8) | ch(0)
}

/// `a` moved `t` of the way toward `b`: a room's floor takes a little of its colour.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let (x, y) = (((a >> shift) & 255) as f32, ((b >> shift) & 255) as f32);
        (js_round(x * (1.0 - t) + y * t) as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// The colour a monitor throws onto the desk and the figure in front of it.
fn screen_glow(action: Action) -> Option<Col> {
    match action {
        Action::Type | Action::Tool => Some(rgba(111, 179, 232, 0.16)),
        Action::Shell | Action::Terminal => Some(rgba(95, 208, 122, 0.14)),
        Action::Read => Some(rgba(238, 240, 244, 0.14)),
        Action::Web => Some(rgba(127, 196, 240, 0.16)),
        Action::Away => None,
        _ => Some(rgba(111, 179, 232, 0.07)),
    }
}

/// One thing a room draws.
type Draw<'a> = Box<dyn FnOnce(&mut Pen) + 'a>;

/// What a room draws, each at its depth (i + j), back to front.
#[derive(Default)]
struct Items<'a>(Vec<(f32, Draw<'a>)>);

impl<'a> Items<'a> {
    fn add(&mut self, depth: f32, draw: impl FnOnce(&mut Pen) + 'a) {
        self.0.push((depth, Box::new(draw)));
    }

    /// In painter's order; among equals the one added first.
    fn draw(mut self, p: &mut Pen) {
        self.0.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, draw) in self.0 {
            draw(p);
        }
    }
}

// ---- the scene -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelKind {
    Agent,
    Room,
}

/// A name tag or a room plate, drawn over the scene at screen resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLabel {
    pub kind: LabelKind,
    /// The agent's leaf id, or the room's group id: what a click on the label selects.
    pub id: String,
    /// Scene pixels of the point the label hangs over.
    pub x: f32,
    pub y: f32,
    pub name: String,
    pub color: u32,
    pub detail: Option<String>,
    /// The tag of an empty desk (the shell ended), drawn dimmed.
    pub dim: bool,
}

/// A figure's footprint in scene pixels (bubble and sign included): what a hover or a click
/// lands on.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneHit {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy)]
struct Live {
    x: f32,
    y: f32,
    look: Look,
}

/// Where a figure is drawn this tick.
#[derive(Clone, Copy)]
struct Step {
    x: f32,
    y: f32,
    walking: bool,
}

/// Eases a figure toward its target, so a change of place reads as a walk across the room.
fn move_to(live: &mut HashMap<String, Live>, id: &str, target: Pt) -> Step {
    let Some(l) = live.get_mut(id) else {
        live.insert(id.to_owned(), Live { x: target.0, y: target.1, look: look_for(id) });
        return Step { x: target.0, y: target.1, walking: false };
    };
    let (dx, dy) = (target.0 - l.x, target.1 - l.y);
    let dist = dx.hypot(dy);
    if dist < 2.0 {
        (l.x, l.y) = target;
        return Step { x: l.x, y: l.y, walking: false };
    }
    let step = dist.min(12.0);
    l.x += dx / dist * step;
    l.y += dy / dist * step;
    Step { x: l.x, y: l.y, walking: true }
}

/// What a step leaves for the window: the tags and plates, and where the figures are.
#[derive(Default)]
struct Drawn {
    labels: Vec<SceneLabel>,
    hits: Vec<SceneHit>,
    /// The figures drawn this step; the others have left.
    wanted: HashSet<String>,
}

/// The office as it stands: the picture, and per figure where it walks and how it looks.
#[derive(Default)]
pub struct Scene {
    canvas: Canvas,
    live: HashMap<String, Live>,
    /// Desk slot per agent id, per room, kept while the figure stays in that room: closing the
    /// first pane must not move every other figure one desk over.
    seat_of: HashMap<String, HashMap<String, usize>>,
    tick: u64,
    drawn: Drawn,
}

impl Scene {
    /// The picture of the last [`Scene::step`].
    pub fn image(&self) -> &Canvas {
        &self.canvas
    }

    pub fn labels(&self) -> &[SceneLabel] {
        &self.drawn.labels
    }

    pub fn hits(&self) -> &[SceneHit] {
        &self.drawn.hits
    }

    /// One animation step: `rooms` drawn at the local `hour` (the windows and the lamps).
    pub fn step(&mut self, rooms: &[Room], hour: u32) {
        self.tick += 1;
        self.render(rooms, daylight(hour));
    }

    fn render(&mut self, rooms: &[Room], light: Daylight) {
        let empty = HashMap::new();
        let mut next = HashMap::new();
        let counts: Vec<usize> = rooms
            .iter()
            .map(|room| {
                let ids: Vec<&str> = room.agents.iter().map(|a| a.id.as_str()).collect();
                let slots = assign_stable(self.seat_of.get(&room.id).unwrap_or(&empty), &ids);
                let top = slots.values().map(|&s| s + 1).max().unwrap_or(0);
                next.insert(room.id.clone(), slots);
                ids.len().max(top)
            })
            .collect();
        self.seat_of = next;
        let grid = layout_rooms(&counts);
        let (ti, tj) = (grid.ti, grid.tj);
        let w = ((ti + tj) * TW / 2.0 + MARGIN * 2.0) as usize;
        let h = ((ti + tj) * TH / 2.0 + WALL_H + SLAB + TOP_ROOM + MARGIN * 2.0) as usize;
        self.canvas.reset(w, h, c::BG);
        self.drawn = Drawn::default();
        let placeholder = Room {
            id: String::new(),
            name: NO_ROOM_NAME.into(),
            color: NO_ROOM_COLOR,
            agents: Vec::new(),
        };
        let mut frames: Vec<(&Room, f32, f32, f32, Vec<Seat>)> = rooms
            .iter()
            .zip(grid.frames)
            .map(|(room, f)| (room, f.oi, f.oj, f.h, f.seats))
            .collect();
        if frames.is_empty() {
            frames.push((&placeholder, 0.0, 0.0, ROOM_H_MIN, Vec::new()));
        }
        // The grid cells no room fills (seven rooms on a 3x3 grid leave two) become a lobby.
        let step = ROOM_W + ROOM_GAP;
        let cols = frames.iter().map(|f| js_round(f.1 / step) as usize).max().unwrap_or(0) + 1;
        let mut row_oj: Vec<f32> = Vec::new();
        for f in &frames {
            if !row_oj.contains(&f.2) {
                row_oj.push(f.2);
            }
        }
        row_oj.sort_by(f32::total_cmp);
        let mut lobbies: Vec<(f32, f32, f32)> = Vec::new();
        for &oj in &row_oj {
            let h = frames.iter().find(|f| f.2 == oj).map_or(ROOM_H_MIN, |f| f.3);
            for col in 0..cols {
                let oi = col as f32 * step;
                if !frames.iter().any(|f| f.1 == oi && f.2 == oj) {
                    lobbies.push((oi, oj, h));
                }
            }
        }
        let boxes: Vec<_> = frames.iter().map(|f| (f.1, f.2, f.3, f.0.color)).collect();
        let base = (MARGIN + tj * TW / 2.0, MARGIN + TOP_ROOM + WALL_H);
        let mut pen = Pen { c: &mut self.canvas, ox: base.0, oy: base.1 };
        draw_building(&mut pen, &boxes, &lobbies, (ti, tj), light);

        // Rooms and lobbies back to front, by their corner's depth.
        let mut order: Vec<(f32, usize, bool)> = Vec::new();
        order.extend(frames.iter().enumerate().map(|(k, f)| (f.1 + f.2, k, true)));
        order.extend(lobbies.iter().enumerate().map(|(k, l)| (l.0 + l.1, k, false)));
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, k, is_room) in order {
            if is_room {
                let (room, oi, oj, gh, seats) = &frames[k];
                let ctx = RoomCtx {
                    room,
                    first_col: *oi == 0.0,
                    first_row: *oj == 0.0,
                    gh: *gh,
                    seats,
                    slots: self.seat_of.get(&room.id).unwrap_or(&empty),
                    tick: self.tick,
                    light,
                };
                draw_room(&mut pen.at(*oi, *oj), &ctx, &mut self.live, &mut self.drawn);
            } else {
                let (oi, oj, h) = lobbies[k];
                draw_lobby(&mut pen.at(oi, oj), h, self.tick);
            }
        }
        let wanted = &self.drawn.wanted;
        self.live.retain(|id, _| wanted.contains(id));
    }
}

/// An empty grid cell furnished as a lobby: a rug, two sofas over a low table, plants.
fn draw_lobby(p: &mut Pen, h: f32, tick: u64) {
    let (ci, cj) = (ROOM_W / 2.0, h / 2.0);
    p.diamond(ci, cj, 3.0, hex(0x3f4356));
    p.diamond(ci, cj, 2.6, hex(0x474b60));
    let mut items = Items::default();
    items.add(ci - 1.0 + cj - 1.6, move |p| sofa(p, ci - 1.0, cj - 1.7));
    items.add(ci - 1.0 + cj + 1.2, move |p| sofa(p, ci - 1.0, cj + 0.9));
    items.add(ci + cj, move |p| {
        p.shadow(ci, cj, 0.8);
        let wood = (c::TABLE_LIGHT, c::TABLE, c::TABLE_RIM);
        p.cube((ci - 0.8, cj - 0.4, 1.6, 0.8, 12.0), wood, 0.0, Some(hex(0xd4ad82)));
        let (mx, my) = p.px(ci + 0.1, cj, 12.0);
        p.rect(mx - 3.0, my - 7.0, 6.0, 6.0, c::CUP);
        p.rect(mx + 3.0, my - 5.0, 2.0, 2.0, c::CUP);
    });
    for (i, j) in [(1.2, 1.2), (ROOM_W - 1.0, 1.2), (1.2, h - 1.2), (ROOM_W - 1.0, h - 1.2)] {
        items.add(i + j, move |p| plant(p, i, j));
    }
    items.add(ci + 3.2 + cj, move |p| coffee_machine(p, ci + 3.2, cj - 0.3, tick));
    items.draw(p);
}

/// The building every room sits in: one floor slab, corridor tiles between the rooms, and the
/// two outer walls at full height with windows. Rooms only get low partitions: a full wall of a
/// room nearer the camera would hide the front strip of the room behind it.
/// `rooms` are `(oi, oj, h, colour)`, `lobbies` `(oi, oj, h)`, `(ti, tj)` the building's size.
fn draw_building(
    p: &mut Pen,
    rooms: &[(f32, f32, f32, u32)],
    lobbies: &[(f32, f32, f32)],
    (ti, tj): (f32, f32),
    light: Daylight,
) {
    let inside = |i: f32, j: f32, (oi, oj, h): (f32, f32, f32)| {
        (oi..oi + ROOM_W).contains(&i) && (oj..oj + h).contains(&j)
    };
    let room_at = |i: f32, j: f32| rooms.iter().find(|r| inside(i, j, (r.0, r.1, r.2)));
    let in_lobby = |i: f32, j: f32| lobbies.iter().any(|&l| inside(i, j, l));
    let (a, b) = (p.px(0.0, tj, 0.0), p.px(ti, tj, 0.0));
    p.poly(&[a, b, (b.0, b.1 + SLAB), (a.0, a.1 + SLAB)], c::SLAB_L);
    let (a, b) = (p.px(ti, 0.0, 0.0), p.px(ti, tj, 0.0));
    p.poly(&[a, b, (b.0, b.1 + SLAB), (a.0, a.1 + SLAB)], c::SLAB_R);
    // a room's floor takes a little of the room's colour; corridors and lobbies stay grey
    for i in 0..ti as usize {
        for j in 0..tj as usize {
            let (fi, fj) = (i as f32, j as f32);
            let even = (i + j).is_multiple_of(2);
            let col = match room_at(fi, fj) {
                Some(r) => hex(mix(if even { c::FLOOR_A } else { c::FLOOR_B }, r.3, 0.2)),
                None if in_lobby(fi, fj) => hex(if even { c::FLOOR_A } else { c::FLOOR_B }),
                None => {
                    if even {
                        c::CORRIDOR_A
                    } else {
                        c::CORRIDOR_B
                    }
                }
            };
            let (i1, j1) = (fi + 1.0, fj + 1.0);
            let pts = [p.px(fi, fj, 0.0), p.px(i1, fj, 0.0), p.px(i1, j1, 0.0), p.px(fi, j1, 0.0)];
            p.poly(&pts, col);
        }
    }
    for i in 0..=ti as usize {
        let (a, b) = (p.px(i as f32, 0.0, 0.0), p.px(i as f32, tj, 0.0));
        p.line(a, b, c::FLOOR_LINE);
    }
    for j in 0..=tj as usize {
        let (a, b) = (p.px(0.0, j as f32, 0.0), p.px(ti, j as f32, 0.0));
        p.line(a, b, c::FLOOR_LINE);
    }
    let (a, b) = (p.px(0.0, tj, 0.0), p.px(ti, tj, 0.0));
    p.line(a, b, c::FLOOR_EDGE);
    let (a, b) = (p.px(ti, 0.0, 0.0), p.px(ti, tj, 0.0));
    p.line(a, b, c::FLOOR_EDGE);
    // outer walls: upper and lower bands, a coping on top, a baseboard at the floor
    let left = |p: &Pen, h0: f32, h1: f32| {
        [p.px(0.0, 0.0, h0), p.px(0.0, tj, h0), p.px(0.0, tj, h1), p.px(0.0, 0.0, h1)]
    };
    let right = |p: &Pen, h0: f32, h1: f32| {
        [p.px(0.0, 0.0, h0), p.px(ti, 0.0, h0), p.px(ti, 0.0, h1), p.px(0.0, 0.0, h1)]
    };
    let bands = [
        (left(p, WALL_H, 0.0), c::WALL_L),
        (left(p, 30.0, 0.0), c::WALL_LOW_L),
        (right(p, WALL_H, 0.0), c::WALL_R),
        (right(p, 30.0, 0.0), c::WALL_LOW_R),
    ];
    for (band, col) in bands {
        p.poly(&band, col);
    }
    let (a, b) = (p.px(0.0, 0.0, 30.0), p.px(0.0, tj, 30.0));
    p.line(a, b, c::WALL_LINE);
    let (a, b) = (p.px(0.0, 0.0, 30.0), p.px(ti, 0.0, 30.0));
    p.line(a, b, c::WALL_LINE);
    let bands = [
        (left(p, WALL_H, WALL_H - 4.0), c::WALL_TOP),
        (right(p, WALL_H, WALL_H - 4.0), c::WALL_TOP),
        (left(p, 6.0, 0.0), c::BASE),
        (right(p, 6.0, 0.0), c::BASE),
    ];
    for (band, col) in bands {
        p.poly(&band, col);
    }
    let (a, b) = (p.px(0.0, 0.0, 6.0), p.px(0.0, tj, 6.0));
    p.line(a, b, c::BASE_DARK);
    let (a, b) = (p.px(0.0, 0.0, 6.0), p.px(ti, 0.0, 6.0));
    p.line(a, b, c::BASE_DARK);
    let (a, b) = (p.px(0.0, 0.0, WALL_H), p.px(0.0, 0.0, 0.0));
    p.line(a, b, c::WALL_TOP);
    // windows every few tiles along both outer walls, skipping the corridors (stepped in f64,
    // as JavaScript steps them)
    let mut t = 1.4_f64;
    while t + 2.2 <= f64::from(tj) - 0.6 {
        if room_at(0.0, (t + 1.0) as f32).is_some() {
            window_on_wall(p, false, t as f32, (t + 2.2) as f32, light);
        }
        t += 3.4;
    }
    let mut t = 3.4_f64;
    while t + 2.2 <= f64::from(ti) - 0.6 {
        if room_at((t + 1.0) as f32, 0.0).is_some() {
            window_on_wall(p, true, t as f32, (t + 2.2) as f32, light);
        }
        t += 3.4;
    }
}

/// What [`draw_room`] reads about one room.
struct RoomCtx<'a> {
    room: &'a Room,
    /// On the outer walls: no partition on that side, a stripe in its colour instead.
    first_col: bool,
    first_row: bool,
    gh: f32,
    seats: &'a [Seat],
    slots: &'a HashMap<String, usize>,
    tick: u64,
    light: Daylight,
}

/// One room: its low partitions toward the neighbours, its rug, furniture and figures.
fn draw_room(p: &mut Pen, r: &RoomCtx, live: &mut HashMap<String, Live>, out: &mut Drawn) {
    let room = r.room;
    draw_partitions(p, r);
    // the room plate hangs on the back corner, at one height for every room
    let (cx, cy) = p.px(0.0, 0.0, PART_H + 34.0);
    out.labels.push(SceneLabel {
        kind: LabelKind::Room,
        id: room.id.clone(),
        x: cx,
        y: cy - 6.0,
        name: room.name.clone(),
        color: room.color,
        detail: None,
        dim: false,
    });
    let mut items = Items::default();
    add_furniture(&mut items, r);
    add_desks(&mut items, r);
    add_figures(p, &mut items, r, live, out);
    items.draw(p);
}

/// The low partitions on the sides that face another room; the coping wears the room's colour.
fn draw_partitions(p: &mut Pen, r: &RoomCtx) {
    let (gh, gw) = (r.gh, ROOM_W);
    let coping = hex(mix(c::PART_TOP, r.room.color, 0.55));
    let side_j = |p: &Pen, h0: f32, h1: f32| {
        [p.px(0.0, 0.0, h0), p.px(0.0, gh, h0), p.px(0.0, gh, h1), p.px(0.0, 0.0, h1)]
    };
    let side_i = |p: &Pen, h0: f32, h1: f32| {
        [p.px(0.0, 0.0, h0), p.px(gw, 0.0, h0), p.px(gw, 0.0, h1), p.px(0.0, 0.0, h1)]
    };
    if !r.first_col {
        let bands =
            [(side_j(p, PART_H, 0.0), c::WALL_LOW_L), (side_j(p, PART_H, PART_H - 3.0), coping)];
        for (band, col) in bands {
            p.poly(&band, col);
        }
        let (a, b) = (p.px(0.0, 0.0, PART_H), p.px(0.0, 0.0, 0.0));
        p.line(a, b, c::WALL_TOP);
    }
    if !r.first_row {
        let bands =
            [(side_i(p, PART_H, 0.0), c::WALL_LOW_R), (side_i(p, PART_H, PART_H - 3.0), coping)];
        for (band, col) in bands {
            p.poly(&band, col);
        }
        let (a, b) = (p.px(gw, 0.0, PART_H), p.px(gw, 0.0, 0.0));
        p.line(a, b, c::WALL_TOP);
    }
    // a room on the outer walls gets a stripe in its colour along the baseboard instead
    if r.first_col {
        let band = side_j(p, 9.0, 6.0);
        p.poly(&band, coping);
    }
    if r.first_row {
        let band = side_i(p, 9.0, 6.0);
        p.poly(&band, coping);
    }
}

/// The table on its rug with its chairs, the easel, the cabinet, the plants, the sofa and the
/// coffee machine.
fn add_furniture(items: &mut Items, r: &RoomCtx) {
    let (room, gh, t) = (r.room, r.gh, r.tick);
    let any_planning = room.agents.iter().any(|a| a.action == Action::Whiteboard);
    let any_filing = room.agents.iter().any(|a| a.action == Action::Archive);
    let rug = hex(room.color);
    let rug_edge = hex(darker(room.color, 0.8));
    items.add(TABLE.i + TABLE.j - 2.8, move |p| round_table(p, TABLE.i, TABLE.j, rug, rug_edge));
    for s in table_seats() {
        items.add(s.i + s.j, move |p| chair(p, s.i, s.j, false));
    }
    items.add(EASEL.i + EASEL.j, move |p| easel(p, EASEL.i, EASEL.j, t, any_planning));
    let cab = Pt2 { i: 0.4, j: gh - 1.4 };
    items.add(cab.i + cab.j + 0.9, move |p| cabinet(p, cab.i, cab.j, t, any_filing));
    items.add(10.4 + 0.7, |p| plant(p, 10.4, 0.7));
    items.add(10.5 + gh - 0.6, move |p| plant(p, 10.5, gh - 0.6));
    items.add(7.6 + 3.1, |p| plant(p, 7.6, 3.1));
    items.add(4.2 + gh - 1.3, move |p| sofa(p, 4.2, gh - 1.4));
    items.add(7.4 + gh - 1.1, move |p| coffee_machine(p, 7.4, gh - 1.2, t));
}

/// A desk, its monitor and its chair per seat: the screen shows what its owner does, the lamp
/// burns after dark while the owner is in.
fn add_desks(items: &mut Items, r: &RoomCtx) {
    let t = r.tick;
    for (slot, &s) in r.seats.iter().enumerate() {
        let owner = r.room.agents.iter().find(|a| r.slots.get(&a.id) == Some(&slot));
        let owner = owner.map(|a| a.action);
        let d = s.desk;
        let depth = match d.along {
            Along::I => d.i0 + 1.0 + d.j0 + 0.5,
            Along::J => d.i0 + 0.5 + d.j0 + 1.0,
        };
        let lamp = r.light != Daylight::Day && owner.is_some_and(|a| a != Action::Away);
        let shown = match owner {
            Some(Action::Meeting | Action::Whiteboard | Action::Archive) => Action::Idle,
            Some(a) => a,
            None => Action::Away,
        };
        items.add(depth, move |p| {
            desk(p, d.i0, d.j0, d.along, lamp);
            let (mx, my) = p.px(s.screen.i, s.screen.j, 26.0);
            monitor(p, mx, my, shown, t);
            // the screen's light on the desk and on whoever sits in front of it
            if let Some(glow) = screen_glow(shown) {
                p.diamond((s.screen.i + s.at.i) / 2.0, (s.screen.j + s.at.j) / 2.0, 1.1, glow);
            }
        });
        items.add(s.at.i + s.at.j - 0.01, move |p| chair(p, s.at.i, s.at.j, true));
    }
}

/// The room's agents where they stand or sit, an away one as a dimmed tag at its empty desk,
/// and each one's subagents at the table.
fn add_figures(
    p: &Pen,
    items: &mut Items,
    r: &RoomCtx,
    live: &mut HashMap<String, Live>,
    out: &mut Drawn,
) {
    let (room, t) = (r.room, r.tick);
    let seat_for = |id: &str| r.slots.get(id).and_then(|&slot| r.seats.get(slot)).copied();
    let placements = place(room, seat_for, r.gh);
    let table_seats = table_seats();
    let mut minion_seat = room.agents.iter().filter(|a| a.action == Action::Meeting).count();
    for a in &room.agents {
        out.wanted.insert(a.id.clone());
        let Some(&pl) = placements.get(&a.id) else { continue };
        if a.action == Action::Away {
            let (x, y) = p.px(pl.at.i, pl.at.j, 0.0);
            out.labels.push(SceneLabel {
                kind: LabelKind::Agent,
                id: a.id.clone(),
                x,
                y: y - 44.0,
                name: a.name.clone(),
                color: a.color,
                detail: None,
                dim: true,
            });
            continue;
        }
        let (look, home) = add_figure(p, items, t, a, pl, live, out);
        let shirt = |id: &str, live: &HashMap<String, Live>| Look {
            shirt: look.shirt,
            shirt_shade: look.shirt_shade,
            ..live[id].look
        };
        let prefix = format!("{}#", a.id);
        let ids: HashSet<String> = a.minions.iter().map(|m| format!("{prefix}{}", m.id)).collect();
        for (k, minion) in a.minions.iter().enumerate() {
            let s = table_seats[minion_seat % table_seats.len()];
            let overflow = (minion_seat / table_seats.len()) as f32;
            minion_seat += 1;
            let at = if overflow > 0.0 {
                Pt2 { i: s.i + 0.6 * overflow, j: s.j + 0.6 * overflow }
            } else {
                s
            };
            let mid = format!("{prefix}{}", minion.id);
            // A new one comes out of its agent's figure and walks to the table (#458).
            let start = || Live { x: home.0, y: home.1, look: look_for(&mid) };
            live.entry(mid.clone()).or_insert_with(start);
            let mm = move_to(live, &mid, p.px(at.i, at.j, 0.0));
            let mlook = shirt(&mid, live);
            out.wanted.insert(mid);
            let pose = match (mm.walking, overflow > 0.0) {
                (true, _) => Pose::Walk,
                (false, true) => Pose::Stand,
                (false, false) => Pose::Sit,
            };
            let opts = FigureOpts {
                facing: if mm.walking { Facing::Front } else { facing_table(at) },
                pose,
                scale: MINION_SCALE,
                tick: t + k as u64,
                action: if mm.walking { Action::Idle } else { Action::Meeting },
                look: mlook,
                headphones_on: false,
            };
            let head_top = mm.y - MINION_SCALE * if pose == Pose::Sit { 33.0 } else { 37.0 };
            let says = if mm.walking { None } else { minion_says(minion.action) };
            let depth = at.i + at.j + 0.02 + if mm.walking { 0.5 } else { 0.0 };
            items.add(depth, move |p| {
                figure(p, mm.x, mm.y, &opts);
                if let Some((says, color)) = says {
                    bubble(p, mm.x, head_top, says, t + k as u64, color);
                }
            });
            if !minion.name.is_empty() {
                out.labels.push(SceneLabel {
                    kind: LabelKind::Agent,
                    id: a.id.clone(),
                    x: mm.x,
                    y: head_top - 4.0 - if says.is_some() { 36.0 } else { 0.0 },
                    name: minion.name.clone(),
                    color: a.color,
                    detail: None,
                    dim: true,
                });
            }
        }
        // One that ended walks back into its agent's figure, then it is gone.
        let ended: Vec<String> = live
            .keys()
            .filter(|id| id.starts_with(&prefix) && !ids.contains(*id))
            .cloned()
            .collect();
        for mid in ended {
            // An unnamed one stands in until the list comes (a spawn's own line has none): it goes
            // at once, and the named one walks out in its place.
            if mid[prefix.len()..].starts_with('?') {
                continue;
            }
            let mm = move_to(live, &mid, home);
            if !mm.walking {
                continue;
            }
            let opts = FigureOpts {
                facing: Facing::Front,
                pose: Pose::Walk,
                scale: MINION_SCALE,
                tick: t,
                action: Action::Idle,
                look: shirt(&mid, live),
                headphones_on: false,
            };
            out.wanted.insert(mid);
            let depth = pl.at.i + pl.at.j + 0.5;
            items.add(depth, move |p| figure(p, mm.x, mm.y, &opts));
        }
    }
}

/// A subagent is three quarters of its agent's size.
const MINION_SCALE: f32 = 0.75;

/// A subagent's bubble: an agent's, and as it has no monitor, its typing and its shell too.
fn minion_says(action: Action) -> Option<(Says, Col)> {
    match action {
        Action::Type => Some((Says::Icon(Icon::Pen), c::INK)),
        Action::Shell => Some((Says::Icon(Icon::Gear), c::INK)),
        a => says_for(a),
    }
}

/// The bubble over an agent doing `action`, if that has one.
fn says_for(action: Action) -> Option<(Says, Col)> {
    match action {
        Action::Think => Some((Says::Dots, c::INK)),
        Action::Wave => Some((Says::Icon(Icon::Q), hex(0xb8860b))),
        Action::Done => Some((Says::Icon(Icon::Check), hex(0x2f7d3f))),
        Action::Tool => Some((Says::Icon(Icon::Gear), c::INK)),
        Action::Web => Some((Says::Icon(Icon::Globe), hex(0x1d4f8a))),
        Action::Read => Some((Says::Icon(Icon::Book), c::INK)),
        Action::Whiteboard => Some((Says::Icon(Icon::Pen), c::INK)),
        _ => None,
    }
}

/// Agent `a` at its place `pl`, walking there when it moved, with its bubble, its tag and what a
/// click lands on; hands back how it looks, which its subagents take their shirt from, and where
/// it is this step, where they come from and go back to.
fn add_figure(
    p: &Pen,
    items: &mut Items,
    t: u64,
    a: &Agent,
    pl: Placement,
    live: &mut HashMap<String, Live>,
    out: &mut Drawn,
) -> (Look, Pt) {
    let target = p.px(pl.at.i, pl.at.j, 0.0);
    let m = move_to(live, &a.id, target);
    let look = live[&a.id].look;
    let depth = pl.at.i + pl.at.j + if m.walking { 0.5 } else { 0.0 };
    let pose = if m.walking { Pose::Walk } else { pl.pose };
    let facing = match m.walking {
        true if target.1 > m.y => Facing::Front,
        true => Facing::Back,
        false => pl.facing,
    };
    let action = a.action;
    let head_top = m.y - if pose == Pose::Sit { 33.0 } else { 37.0 };
    let opts = FigureOpts {
        facing,
        pose,
        scale: 1.0,
        tick: t,
        action: if m.walking { Action::Idle } else { action },
        look,
        // `pl.seat` stays the desk during a meeting, so the table has to be ruled out by name.
        headphones_on: look.headphones
            && !m.walking
            && pose == Pose::Sit
            && pl.seat.is_some()
            && action != Action::Meeting,
    };
    // A finished agent's ✓ goes once its pane was looked at (#756).
    let says = says_for(action).filter(|_| action != Action::Done || a.unseen);
    let at = pl.at;
    items.add(depth, move |p| {
        if !m.walking && pose == Pose::Stand {
            p.shadow(at.i, at.j, 0.35);
        }
        figure(p, m.x, m.y, &opts);
        if m.walking {
            return;
        }
        if let Some((says, color)) = says {
            // the question bobs
            let bob = if action == Action::Wave { (t % 2) as f32 * 2.0 } else { 0.0 };
            bubble(p, m.x, head_top - bob, says, t, color);
        }
    });
    let sign = if action == Action::Approval { 28.0 } else { 0.0 };
    let tag_y = head_top - sign - if says.is_some() { 36.0 } else { 0.0 };
    out.labels.push(SceneLabel {
        kind: LabelKind::Agent,
        id: a.id.clone(),
        x: m.x,
        y: tag_y - 4.0,
        name: a.name.clone(),
        color: a.color,
        detail: a.detail.clone(),
        dim: false,
    });
    out.hits.push(SceneHit {
        id: a.id.clone(),
        x: js_round(m.x) - 13.0,
        y: tag_y - 2.0,
        w: 26.0,
        h: m.y - tag_y + 6.0,
    });
    (look, (m.x, m.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Minion;

    fn agent(id: &str, action: Action) -> Agent {
        Agent {
            id: id.into(),
            name: id.into(),
            action,
            color: 0x5fa3a3,
            detail: None,
            minions: Vec::new(),
            title: String::new(),
            waiting: false,
            unseen: false,
        }
    }

    fn room(id: &str, agents: Vec<Agent>) -> Room {
        Room { id: id.into(), name: id.into(), color: 0x5a4a7a, agents }
    }

    fn size(s: &Scene) -> (usize, usize) {
        (s.image().width(), s.image().height())
    }

    #[test]
    fn the_picture_grows_with_the_rooms_and_holds_a_plate_each() {
        let mut s = Scene::default();
        s.step(&[], 12);
        let one = size(&s);
        // No tab: one room that says so.
        assert_eq!(s.labels().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), [NO_ROOM_NAME]);
        let rooms = [room("a", vec![agent("p1", Action::Type)]), room("b", vec![])];
        s.step(&rooms, 12);
        let two = size(&s);
        assert!(two.0 > one.0, "{one:?} {two:?}");
        let plates = s.labels().iter().filter(|l| l.kind == LabelKind::Room);
        assert_eq!(plates.map(|l| l.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        // The figure is drawn where it can be clicked, its tag above its head.
        assert_eq!(s.hits().len(), 1);
        let (hit, tag) = (&s.hits()[0], s.labels().iter().find(|l| l.id == "p1").unwrap());
        assert!(tag.y < hit.y + hit.h && tag.x > hit.x && tag.x < hit.x + hit.w);
    }

    #[test]
    fn a_figure_keeps_its_desk_when_the_one_before_it_leaves() {
        let mut s = Scene::default();
        let two = [room("a", vec![agent("p1", Action::Type), agent("p2", Action::Type)])];
        s.step(&two, 12);
        let before = s.hits().iter().find(|h| h.id == "p2").unwrap().clone();
        s.step(&[room("a", vec![agent("p2", Action::Type)])], 12);
        assert_eq!(s.hits()[0], before);
    }

    #[test]
    fn a_figure_walks_to_its_new_place_in_steps() {
        let mut s = Scene::default();
        s.step(&[room("a", vec![agent("p1", Action::Type)])], 12);
        let desk = s.hits()[0].clone();
        s.step(&[room("a", vec![agent("p1", Action::Meeting)])], 12);
        let first = s.hits()[0].clone();
        // A step of at most 12 px toward the table (feet to feet), not a jump.
        let moved = (first.x - desk.x).hypot((first.y + first.h) - (desk.y + desk.h));
        assert!(moved > 0.0 && moved <= 13.0, "{moved}");
    }

    #[test]
    fn subagents_walk_from_their_agent_to_the_table_and_back() {
        let minion =
            |id: &str, name: &str, action| Minion { id: id.into(), name: name.into(), action };
        let mut s = Scene::default();
        let mut boss = agent("p1", Action::Type);
        let step = |s: &mut Scene, boss: &Agent, n: usize| {
            for _ in 0..n {
                s.step(&[room("a", vec![boss.clone()])], 12);
            }
        };
        step(&mut s, &boss, 1);
        let desk = (s.live["p1"].x, s.live["p1"].y);
        boss.minions = vec![minion("a1", "Explore", Action::Read), minion("a2", "", Action::Think)];
        step(&mut s, &boss, 1);
        // Out of its agent's figure: one stride from it, not at the table yet.
        let out = &s.live["p1#a1"];
        assert!((out.x - desk.0).hypot(out.y - desk.1) <= 13.0);
        step(&mut s, &boss, 100);
        let tags: Vec<&str> =
            s.labels().iter().filter(|l| l.dim).map(|l| l.name.as_str()).collect();
        assert_eq!(tags, ["Explore"], "a tag for the one with a type");
        // a1 ended: it walks back and is gone once there; a2 stays at the table.
        boss.minions.remove(0);
        step(&mut s, &boss, 1);
        assert!(s.live.contains_key("p1#a1"), "on its way back");
        step(&mut s, &boss, 100);
        assert!(!s.live.contains_key("p1#a1") && s.live.contains_key("p1#a2"));
        // With their agent gone they are gone at once.
        s.step(&[room("a", vec![])], 12);
        assert!(!s.live.contains_key("p1#a2"));
    }

    #[test]
    fn a_done_figure_has_its_check_until_its_pane_is_seen() {
        let check = hex(0x2f7d3f).rgb;
        let drawn = |unseen: bool| {
            let mut s = Scene::default();
            let a = Agent { unseen, ..agent("p1", Action::Done) };
            s.step(&[room("a", vec![a])], 12);
            let tag = s.labels().iter().find(|l| l.id == "p1").unwrap().y;
            (s.image().pixels().contains(&check), tag)
        };
        let ((new, tag_new), (seen, tag_seen)) = (drawn(true), drawn(false));
        assert!(new && !seen, "{new} {seen}");
        // The tag comes down to the head where the bubble went.
        assert!(tag_seen > tag_new, "{tag_new} {tag_seen}");
    }

    #[test]
    fn headphones_stay_at_the_desk() {
        let phones = hex(0x2b2b36).rgb;
        let id = (0..1000).map(|n| format!("p{n}")).find(|id| look_for(id).headphones).unwrap();
        let worn = |action: Action| {
            let mut s = Scene::default();
            s.step(&[room("a", vec![agent(&id, action)])], 12);
            s.image().pixels().contains(&phones)
        };
        assert!(worn(Action::Type));
        assert!(!worn(Action::Meeting));
    }

    #[test]
    fn the_night_lights_the_lamps_of_occupied_desks_only() {
        let lamp = hex(0xffc65c).rgb;
        let lit = |hour: u32, action: Action| {
            let mut s = Scene::default();
            s.step(&[room("a", vec![agent("p1", action)])], hour);
            s.image().pixels().contains(&lamp)
        };
        assert!(!lit(12, Action::Type));
        assert!(lit(23, Action::Type));
        assert!(!lit(23, Action::Away));
    }
}
