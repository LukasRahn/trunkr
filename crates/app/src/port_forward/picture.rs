//! The port forward editor's picture as a scene (#690): This PC, a wall whose one hole is the SSH
//! port, the SSH server and, past it, the target's machine or the internet. What it shows is
//! [`trunkr_core::port_forward::scene`]; this paints it, the tunnel in the forward's state: its
//! flow line moving while it connects or is on, and packets running along it while it is on.

use std::time::Duration;

use gpui::{
    Animation, AnimationElement, AnimationExt, AnyElement, App, BoxShadow, Div, ElementId, Hsla,
    SharedString, div, point, prelude::*, px, relative, svg,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::port_forward::{Part, Scene};
use trunkr_ui::{Tip, cut_text, hsla, motion};

use super::Status;
use crate::icons;

/// A machine's port tag: at most this wide (`127.0.0.1:65535` fits), centred on its icon as its
/// name is. The machine itself is only as wide as the icon, so both reach over the way beside it.
const LABEL_W: f32 = 130.0;
/// A machine's name at most, and the room a machine past the server has for its name and tag.
const NAME_W: f32 = 104.0;
const NAME_H: f32 = 18.0;
const GAP: f32 = 6.0;
/// The icons' row; the tunnel runs through its middle.
const ICON_H: f32 = 52.0;
const WIRE_H: f32 = 16.0;
const TAG_H: f32 = 24.0;
const HEIGHT: f32 = NAME_H + GAP + ICON_H + WIRE_H + TAG_H;
/// The tunnel's middle and the tags' middle, from the top of the machines' row.
const MID: f32 = NAME_H + GAP + ICON_H / 2.0;
const TAG_MID: f32 = HEIGHT - TAG_H / 2.0;
const PC_W: f32 = 56.0;
/// A server's width, and the globe's.
const RACK_W: f32 = 44.0;
/// The tunnel: a pipe this high around its middle.
const PIPE: f32 = 14.0;
const WALL_W: f32 = 26.0;
const BRICK_H: f32 = 10.0;
/// The wall's hole, around the tunnel.
const HOLE: f32 = 26.0;
const LABEL_H: f32 = 16.0;
/// The least of the way from This PC to the server, and of the one on to a third machine, which
/// stays short: the tunnel gets the room.
const TUNNEL_MIN: f32 = 70.0;
const LINK_MIN: f32 = 36.0;
const LINK_MAX: f32 = 56.0;
/// Beside the outer machines' labels.
const PAD: f32 = 4.0;
/// The least width that shows three machines whole: Settings' editor is about 430 px wide, and
/// this narrow in the smallest window.
pub(crate) const MIN_W: f32 = 2.0 * PAD
    + (LABEL_W - PC_W) / 2.0
    + PC_W
    + TUNNEL_MIN
    + RACK_W
    + LINK_MIN
    + RACK_W
    + (NAME_W - RACK_W) / 2.0
    + 2.0;
/// A packet's way from one end of the tunnel to the other.
const PACKET_MS: u64 = 1500;
/// The flow line inside a pipe: dashes this long, this far apart.
const DASH: f32 = 7.0;
const DASH_GAP: f32 = 6.0;
/// More dashes than the widest pipe needs.
const DASHES: usize = 64;

const GLOBE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 44 44" fill="none" stroke="black" stroke-width="1.5"><circle cx="22" cy="22" r="21"/><ellipse cx="22" cy="22" rx="9" ry="21"/><path d="M1 22h42M4.5 11.5q17.5 6 35 0M4.5 32.5q17.5-6 35 0"/></svg>"#;

/// The tunnel's look: the forward's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Off,
    Connecting,
    On,
    Failed,
}

impl Look {
    fn of(status: &Status) -> Look {
        match status {
            Status::Off => Look::Off,
            Status::Connecting { .. } => Look::Connecting,
            Status::On => Look::On,
            Status::Failed(_) => Look::Failed,
        }
    }

    /// The pipe's colour, and the servers' lights.
    fn colour(self, t: &ChromeTheme) -> Rgba {
        match self {
            Look::Off => t.border_active,
            Look::Connecting => t.warning,
            Look::On => t.text,
            Look::Failed => t.danger,
        }
    }

    /// The dashed line inside the pipe.
    fn flow(self, t: &ChromeTheme) -> Rgba {
        match self {
            Look::Off => t.text_faint.with_alpha(0.45),
            Look::Failed => t.danger.with_alpha(0.7),
            look => look.colour(t),
        }
    }

    /// How long the flow line takes to move by one dash (#690): slowly while it connects, faster
    /// while it is on; still while it is off or failed.
    fn flow_ms(self) -> Option<u64> {
        match self {
            Look::On => Some(700),
            Look::Connecting => Some(1600),
            Look::Off | Look::Failed => None,
        }
    }
}

/// `base_ms` at the motion setting's speed, `None` while nothing may move (reduced motion): what
/// would run then stays where it starts, or is not drawn.
fn moving(cx: &App, base_ms: u64) -> Option<Duration> {
    Some(motion::duration(cx, base_ms)).filter(|d| !d.is_zero())
}

/// A row's dot and the picture's: none while it is off.
pub(crate) fn status_colour(status: &Status, t: &ChromeTheme) -> Option<Rgba> {
    match status {
        Status::Off => None,
        Status::Connecting { .. } => Some(t.warning),
        Status::On => Some(t.text),
        Status::Failed(_) => Some(t.danger),
    }
}

pub(crate) fn status_text(status: &Status) -> String {
    match status {
        Status::Off => "Off".into(),
        Status::Connecting { retry_in_s: None } => "Connecting\u{2026}".into(),
        Status::Connecting { retry_in_s: Some(s) } => format!("Trying again in {s} s"),
        Status::On => "On".into(),
        Status::Failed(why) => why.clone(),
    }
}

/// What the picture needs besides the scene.
pub(crate) struct Picture<'a> {
    pub scene: &'a Scene,
    /// The SSH server's name.
    pub server: &'a str,
    /// The wall's hole: `:22`, or `ssh` when the port is the ssh_config's.
    pub hole: &'a str,
    /// The forward's state; `None` for one not added yet, which shows no state.
    pub status: Option<&'a Status>,
    pub hot: Option<Part>,
}

pub(crate) fn picture(p: Picture, t: &ChromeTheme, cx: &App) -> Div {
    let s = p.scene;
    let look = p.status.map_or(Look::Off, Look::of);
    let on = look == Look::On;
    let hot = |part: Part| p.hot == Some(part);
    let pc_tag = tag("pf-pc-tag", &s.pc_tag, hot(Part::Pc), on, t);
    let screen = pc_icon(look, hot(Part::Pc), t);
    let pc = machine("pf-pc-name", trunkr_core::here!(Begin).into(), screen, PC_W, Some(pc_tag), t)
        .debug_selector(|| "pf-pc".into());
    let server_tag =
        s.server_tag.as_deref().map(|text| tag("pf-server-tag", text, hot(Part::ServerTag), on, t));
    let rack = rack_icon(look, hot(Part::Server), t);
    let server = machine("pf-server-name", p.server.to_owned().into(), rack, RACK_W, server_tag, t)
        .debug_selector(|| "pf-server".into());
    // Two layers on one skeleton: the ways under the machines, so a tag covers the start of the
    // dashed line that leaves it, however wide the tag is.
    let gap = |w: f32| div().flex_none().w(px(w));
    let mut ways = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .child(gap(PC_W))
        .child(tunnel(&p, look, t, cx))
        .child(gap(RACK_W));
    let mut machines = div().flex().child(pc).child(way(TUNNEL_MIN, None)).child(server);
    if let Some(third) = &s.third {
        let icon = if third.internet {
            globe_icon(hot(Part::Third), t)
        } else {
            rack_icon(look, hot(Part::Third), t)
        };
        let third_tag = tag("pf-third-tag", &third.tag, hot(Part::Third), on, t);
        let name = third.name.clone().into();
        let third = machine("pf-third-name", name, icon, RACK_W, Some(third_tag), t)
            .debug_selector(|| "pf-third".into());
        ways = ways.child(link(look, t, cx)).child(gap(RACK_W));
        machines = machines.child(way(LINK_MIN, Some(LINK_MAX))).child(third);
    }
    let row = div().relative().h(px(HEIGHT)).child(ways).child(machines);
    // The room right of the last machine: for the server's tag, or a third machine's shorter one.
    let last = if s.third.is_some() { NAME_W } else { LABEL_W };
    let state = p.status.map(|status| {
        let text = if look == Look::Failed { t.danger } else { t.text_dim };
        let dot = status_colour(status, t)
            .map(|c| div().flex_none().size(px(7.0)).rounded_full().bg(hsla(c)));
        div()
            .debug_selector(|| "pf-scene-state".into())
            .absolute()
            .top(px(8.0))
            .right(px(12.0))
            .max_w(px(260.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(text))
            .children(dot)
            .child(cut_text("pf-scene-state", status_text(status)))
    });
    div()
        .debug_selector(|| "pf-scene".into())
        .overflow_hidden()
        .relative()
        .pl(px(PAD + (LABEL_W - PC_W) / 2.0))
        .pr(px(PAD + (last - RACK_W) / 2.0))
        .pt(px(30.0))
        .pb(px(12.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .bg(hsla(ground(t)))
        .child(row)
        .children(state)
}

/// The small picture on an agent's card (#690): This PC, the wall and the server, nothing named.
pub(crate) fn mini(t: &ChromeTheme, cx: &App) -> Div {
    let mid = ICON_H / 2.0;
    let half = || div().flex_1();
    let between = div()
        .relative()
        .flex_1()
        .h(px(ICON_H))
        .flex()
        .items_start()
        .child(half())
        .child(wall(None, 1, 1, t).mt(px(mid - HOLE / 2.0 - BRICK_H)))
        .child(half())
        .child(pipe("pf-mini-tunnel", Look::Off, false, mid, t, cx));
    div()
        .debug_selector(|| "pf-mini".into())
        .mt(px(2.0))
        .mb(px(8.0))
        .px(px(14.0))
        .py(px(6.0))
        .flex()
        .items_center()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .bg(hsla(ground(t)))
        .child(pc_icon(Look::Off, false, t))
        .child(between)
        .child(rack_icon(Look::Off, false, t))
}

/// What the picture stands on.
fn ground(t: &ChromeTheme) -> Rgba {
    t.ground.mix(t.bg, 0.55)
}

/// A way between two machines, as wide as the room there is: the tunnel or the link, and in the
/// machines' layer the room left for it.
fn way(min: f32, max: Option<f32>) -> Div {
    div().flex_1().min_w(px(min)).when_some(max, |d, max| d.max_w(px(max))).h(px(HEIGHT))
}

/// The light around the part of the picture being typed into.
fn glow(t: &ChromeTheme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(t.ring()),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(8.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// The line colour of a machine: the text's while one of its fields is typed in.
fn edge(hot: bool, t: &ChromeTheme) -> Hsla {
    hsla(if hot { t.text } else { t.border_active })
}

/// One machine, as wide as its icon, which sits on the tunnel's line; its name above and its port
/// as a tag below hang centred on it, reaching over the ways beside it.
fn machine(
    id: &'static str,
    name: SharedString,
    icon: Div,
    icon_w: f32,
    tag: Option<Div>,
    t: &ChromeTheme,
) -> Div {
    let name = div()
        .h(px(NAME_H))
        .max_w(px(NAME_W))
        .flex()
        .items_center()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(cut_text(id, name));
    let icon = div().mt(px(GAP)).h(px(ICON_H)).flex().items_center().justify_center().child(icon);
    let wire = div().w(px(1.0)).h(px(WIRE_H)).bg(hsla(t.border_active));
    let labelled = div()
        .absolute()
        .top_0()
        .left(px((icon_w - LABEL_W) / 2.0))
        .w(px(LABEL_W))
        .flex()
        .flex_col()
        .items_center()
        .child(name)
        .child(icon)
        .when_some(tag, |col, tag| col.child(wire).child(tag));
    div().relative().flex_none().w(px(icon_w)).h(px(HEIGHT)).child(labelled)
}

/// A port on a machine; lit while it is typed in, its line brighter while the forward is on.
fn tag(id: &'static str, text: &str, hot: bool, on: bool, t: &ChromeTheme) -> Div {
    div()
        .debug_selector(move || id.into())
        .h(px(TAG_H))
        .max_w(px(LABEL_W))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(trunkr_ui::rpx(6.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(if hot || on { t.text } else { t.border }))
        .when(hot, |d| d.shadow(glow(t)))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text))
        .child(cut_text(id, text.to_owned()))
}

/// This PC: a screen with a prompt on a stand.
fn pc_icon(look: Look, hot: bool, t: &ChromeTheme) -> Div {
    let line = edge(hot, t);
    let prompt = if look == Look::On { t.text } else { t.text_faint };
    let screen = div()
        .w(px(PC_W))
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(trunkr_ui::rpx(4.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(line)
        .when(hot, |d| d.shadow(glow(t)))
        .child(icons::icon(icons::SHELL, 18.0).text_color(hsla(prompt)));
    div()
        .flex()
        .flex_col()
        .items_center()
        .child(screen)
        .child(div().w(px(4.0)).h(px(6.0)).bg(line))
        .child(div().w(px(28.0)).h(px(2.0)).rounded(trunkr_ui::rpx(1.0)).bg(line))
}

/// A server: three units, each with its light in the tunnel's colour.
fn rack_icon(look: Look, hot: bool, t: &ChromeTheme) -> Div {
    let line = edge(hot, t);
    let light = hsla(if look == Look::Off { t.text_faint } else { look.colour(t) });
    let unit = |last: bool| {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_between()
            .px(px(7.0))
            .when(!last, |d| d.border_b_1().border_color(line))
            .child(div().w(px(16.0)).h(px(2.0)).rounded(trunkr_ui::rpx(1.0)).bg(line))
            .child(div().size(px(5.0)).rounded_full().bg(light))
    };
    div()
        .w(px(RACK_W))
        .h(px(50.0))
        .flex()
        .flex_col()
        .rounded(trunkr_ui::rpx(4.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(line)
        .when(hot, |d| d.shadow(glow(t)))
        .child(unit(false))
        .child(unit(false))
        .child(unit(true))
}

/// The internet, past the server of a SOCKS forward.
fn globe_icon(hot: bool, t: &ChromeTheme) -> Div {
    div()
        .size(px(RACK_W))
        .rounded_full()
        .bg(hsla(t.bg_elev))
        .when(hot, |d| d.shadow(glow(t)))
        .child(svg().data(GLOBE).size(px(RACK_W)).text_color(edge(hot, t)))
}

/// The way from This PC to the server: the wall in its middle, the tunnel through the wall's
/// hole, and from the port the tunnel stands in for, a dashed line that ends in the wall.
fn tunnel(p: &Picture, look: Look, t: &ChromeTheme, cx: &App) -> Div {
    let half = || div().relative().flex_1().h_full();
    let (mut left, mut right) = (half(), half());
    match p.scene.blocked {
        Some(Part::ServerTag) => {
            let tip = concat!("Without the forward the server cannot reach ", trunkr_core::here!());
            right = right.child(blocked(tip, false, t)).child(not_directly(t));
        }
        Some(_) => {
            let tip = "Without the forward this cannot be reached from here";
            left = left.child(blocked(tip, true, t)).child(not_directly(t));
        }
        None => {}
    }
    let above = 2;
    let below = ((HEIGHT - (MID + HOLE / 2.0)) / BRICK_H) as usize;
    let top = MID - HOLE / 2.0 - above as f32 * BRICK_H - LABEL_H;
    way(TUNNEL_MIN, None)
        .debug_selector(|| "pf-tunnel".into())
        .relative()
        .flex()
        .items_start()
        .child(left)
        .child(wall(Some(p.hole), above, below, t).mt(px(top)))
        .child(right)
        .child(pipe("pf-tunnel", look, p.scene.towards_pc, MID, t, cx))
}

/// The dashed line from a tag to the wall, ending in an ✕ there: the way that does not exist, in
/// grey, as nothing failed. It starts at the machine's icon, under the tag, which is drawn over it.
fn blocked(tip: &'static str, from_left: bool, t: &ChromeTheme) -> Tip {
    let line =
        div().flex_1().h(px(2.0)).border_t_2().border_dashed().border_color(hsla(t.text_faint));
    let cross = icons::icon(icons::CLOSE, 11.0).text_color(hsla(t.text_dim));
    let row = div().flex().items_center().gap(px(3.0)).size_full();
    let row = if from_left { row.child(line).child(cross) } else { row.child(cross).child(line) };
    Tip::new("pf-blocked", tip, row)
        .absolute()
        .top(px(TAG_MID - 6.0))
        .h(px(12.0))
        .left(px(if from_left { 0.0 } else { 3.0 }))
        .right(px(if from_left { 3.0 } else { 0.0 }))
}

/// What the dashed line is, over it. In a way too narrow for the words they wrap under the strip's
/// end, out of sight.
fn not_directly(t: &ChromeTheme) -> Div {
    div()
        .absolute()
        .top(px(TAG_MID - 6.0 - LABEL_H))
        .left_0()
        .right_0()
        .h(px(LABEL_H))
        .overflow_hidden()
        .flex()
        .flex_wrap()
        .justify_center()
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(px(LABEL_H))
        .text_color(hsla(t.text_dim))
        .child(div().w(px(1.0)).h(px(LABEL_H)))
        .child("not directly")
}

/// The wall: `above` rows of bricks, the hole the tunnel goes through, `below` rows; over it the
/// SSH port the hole stands for, where it is named.
fn wall(hole: Option<&str>, above: usize, below: usize, t: &ChromeTheme) -> Div {
    let brick = |w: f32| {
        div()
            .w(px(w))
            .h(px(BRICK_H))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(t.border_active))
    };
    let row = |i: usize| {
        let row = div().flex();
        if i.is_multiple_of(2) {
            row.child(brick(WALL_W))
        } else {
            row.child(brick(WALL_W / 2.0)).child(brick(WALL_W / 2.0))
        }
    };
    let label = hole.map(|hole| {
        div()
            .h(px(LABEL_H))
            .whitespace_nowrap()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(hole.to_owned())
    });
    div()
        .flex_none()
        .w(px(WALL_W))
        .flex()
        .flex_col()
        .items_center()
        .children(label)
        .children((0..above).map(&row))
        .child(div().h(px(HOLE)))
        .children((above..above + below).map(&row))
}

/// A pipe as wide as its parent, around `mid` px from its top: two lines, a dashed one inside,
/// the packets, and an ✕ at the server's end once it failed.
fn pipe(id: &'static str, look: Look, back: bool, mid: f32, t: &ChromeTheme, cx: &App) -> Div {
    let colour = hsla(look.colour(t));
    let side = |d: Div| d.absolute().left_0().right_0().h(px(1.5)).bg(colour);
    let failed = look == Look::Failed;
    let line = div()
        .absolute()
        .left_0()
        .right(px(if failed { 22.0 } else { 0.0 }))
        .top(px(PIPE / 2.0 - 1.0))
        .h(px(2.0))
        .overflow_hidden()
        .child(flow((id, DASHES), look, back, t, cx));
    let cross = failed.then(|| {
        div()
            .absolute()
            .right(px(7.0))
            .top(px(PIPE / 2.0 - 5.5))
            .child(icons::icon(icons::CLOSE, 11.0).text_color(hsla(t.danger)))
    });
    // Packets while it is on, three on their way at once.
    let count: usize = if look == Look::On { 3 } else { 0 };
    let packets = (0..count)
        .filter_map(|i| packet((id, i), i as f32 / count as f32, PACKET_MS, back, colour, cx));
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(mid - PIPE / 2.0))
        .h(px(PIPE))
        .child(side(div().top_0()))
        .child(side(div().bottom_0()))
        .child(line)
        .children(cross)
        .children(packets)
}

/// The dashed line inside a pipe, in `look`'s colour. While `look` moves, its dashes run along
/// the pipe by one dash and gap at a time, towards the left when `back`; still while nothing may
/// move.
fn flow(id: impl Into<ElementId>, look: Look, back: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    let period = DASH + DASH_GAP;
    let colour = hsla(look.flow(t));
    let dashes = div()
        .absolute()
        .top_0()
        .left(px(-period))
        .flex()
        .gap(px(DASH_GAP))
        .children((0..DASHES).map(|_| div().flex_none().w(px(DASH)).h(px(2.0)).bg(colour)));
    match look.flow_ms().and_then(|ms| moving(cx, ms)) {
        Some(each) => {
            let run = Animation::new(each).repeat();
            let at = move |d: f32| if back { -d } else { d - 1.0 };
            dashes
                .with_animation(id, run, move |row, d| row.left(px(at(d) * period)))
                .into_any_element()
        }
        None => dashes.into_any_element(),
    }
}

/// One packet running along a pipe, `phase` of the way ahead of the first; towards the left when
/// `back`. None while nothing may move: a packet standing still would read as one stuck.
fn packet(
    id: impl Into<ElementId>,
    phase: f32,
    ms: u64,
    back: bool,
    colour: Hsla,
    cx: &App,
) -> Option<AnimationElement<Div>> {
    let run = Animation::new(moving(cx, ms)?).repeat().with_easing(move |t| (t + phase).fract());
    let at = move |d: f32| if back { 1.0 - d } else { d };
    let dot = div()
        .absolute()
        .top(px(PIPE / 2.0 - 3.5))
        .ml(px(-3.5))
        .size(px(7.0))
        .rounded_full()
        .bg(colour);
    Some(dot.with_animation(id, run, move |dot, d| dot.left(relative(at(d)))))
}

/// From the server to the machine past it: a line with its head, and packets while it is on.
fn link(look: Look, t: &ChromeTheme, cx: &App) -> Div {
    let on = look == Look::On;
    let colour = hsla(if on { t.text } else { t.border_active });
    let line = div().absolute().left_0().right(px(4.0)).top(px(MID - 0.75)).h(px(1.5)).bg(colour);
    let head = div()
        .absolute()
        .right_0()
        .top(px(MID - 5.5))
        .text_size(px(9.0))
        .line_height(px(11.0))
        .text_color(colour)
        .child("\u{25b6}");
    let lane = on.then(|| {
        let packets = (0..2usize)
            .filter_map(|i| packet(("pf-link", i), i as f32 / 2.0, PACKET_MS, false, colour, cx));
        div()
            .absolute()
            .left_0()
            .right(px(6.0))
            .top(px(MID - PIPE / 2.0))
            .h(px(PIPE))
            .children(packets)
    });
    way(LINK_MIN, Some(LINK_MAX)).relative().child(line).child(head).children(lane)
}
