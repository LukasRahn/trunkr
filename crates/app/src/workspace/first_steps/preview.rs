//! The small Trunkr window beside the introduction's questions. It is drawn in the theme in use and
//! has the agent, the bell and the account as they are set now; the part a step is about has a ring.
//! What stands in it otherwise is made up.

use gpui::{AnyElement, App, Corners, Div, FontWeight, Pixels, SharedString, div, prelude::*, px};
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::palette::Rgb;
use trunkr_core::theme_style::Fill;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{MarkShape, cut_text, hsla, mark};

use crate::config::setting_value;
use crate::icons::{self, icon};
use crate::workspace::settings;

/// A part of the window a step can be about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Project,
    Branch,
    Pane,
    Bell,
    Account,
}

const HEIGHT: f32 = 320.0;
const TEXT: f32 = 11.0;
const ROUND: f32 = 6.0;

/// The window, `lit` with a ring on it; `project` is the user's own once there is one.
pub(super) fn window(lit: Option<Part>, project: Option<String>, t: &ChromeTheme, cx: &App) -> Div {
    let ring = |part: Part, el: Div| {
        el.relative().when(lit == Some(part), |d| {
            d.child(
                div()
                    .debug_selector(move || format!("lit-{part:?}"))
                    .absolute()
                    .inset_0()
                    .rounded(trunkr_ui::rpx(ROUND))
                    .border_2()
                    .border_color(hsla(t.ring())),
            )
        })
    };
    // An agent that waits is what Away is about: there it does, while anything says so.
    let status = setting_value(cx, "pulse").is_some_and(|pulse| pulse["enabled"] == true);
    let waits = lit == Some(Part::Bell) && status;
    let needs = t.state(AgentState::NeedsYou.color());
    let agent = crate::agents::default_agent(cx);
    let body = div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .gap(px(6.0))
        .px(px(6.0))
        .pb(px(6.0))
        .child(sidebar(&ring, project, waits, t, cx))
        .child(ring(Part::Pane, agent_pane(agent, waits, t, cx)).flex_1())
        .child(shell_pane(t, cx).flex_1());
    let corners = Corners::all(trunkr_ui::rpx(10.0));
    let small = div()
        .relative()
        .h(px(HEIGHT))
        .flex()
        .flex_col()
        .rounded(trunkr_ui::rpx(10.0))
        .overflow_hidden()
        .border_1()
        .border_color(hsla(t.border))
        .bg(hsla(t.ground))
        .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
        .text_size(px(TEXT))
        .children(crate::ground::layer(false, corners, None, cx))
        .child(title_bar(ring(Part::Bell, bell(waits, needs, t)), waits, t, cx))
        .child(body);
    // The cat sits on the window's edge, as she does in the title bar of the real one.
    let cat = crate::workspace::cat::sitting(cx);
    div()
        .child(div().h(px(28.0)).flex().justify_end().pr(px(tokens::SPACE_XL)).children(cat))
        .child(small)
}

/// What the theme fills a part with, under it; `corners` as the part's.
fn filled(fill: &Option<Fill>, corners: Corners<Pixels>) -> Option<Div> {
    fill.as_ref().map(|fill| trunkr_ui::fill_layer(fill, corners))
}

fn title_bar(bell: Div, waits: bool, t: &ChromeTheme, cx: &App) -> Div {
    let top = trunkr_ui::rpx(10.0);
    let corners = Corners { top_left: top, top_right: top, ..Corners::all(px(0.0)) };
    let search = div()
        .w(px(110.0))
        .h(px(18.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(trunkr_ui::rpx(5.0))
        .bg(hsla(t.bg))
        .text_color(hsla(t.text_faint))
        .child("Search\u{2026}");
    div()
        .flex_none()
        .h(px(32.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .relative()
        .children(filled(&crate::theme::style(cx).title_bar, corners))
        .child(icons::mark(13.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Trunkr"))
        .child(search)
        .child(div().flex_1())
        .children(waits.then(|| div().text_color(hsla(t.text_dim)).child("Needs you")))
        .child(bell)
}

/// The bell, and beside it how many wait.
fn bell(waits: bool, needs: Rgba, t: &ChromeTheme) -> Div {
    let colour = if waits { needs.readable_on(t.ground) } else { t.text_dim };
    div()
        .h(px(20.0))
        .px(px(5.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .text_color(hsla(colour))
        .child(icon(icons::BELL, 12.0).text_color(hsla(colour)))
        .children(waits.then_some("1"))
}

fn sidebar(
    ring: &impl Fn(Part, Div) -> Div,
    project: Option<String>,
    waits: bool,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let row = || div().h(px(24.0)).px(px(6.0)).flex().items_center().gap(px(5.0));
    let branch = |name: &'static str, state: AgentState, shape: MarkShape| {
        row()
            .pl(px(16.0))
            .text_color(hsla(t.text_dim))
            .child(icon(icons::BRANCH, 11.0).text_color(hsla(t.text_faint)))
            .child(div().flex_1().child(name))
            .child(mark(shape, t.state(state.color()), t.bg, 7.0))
    };
    let first = match waits {
        true => branch("main", AgentState::NeedsYou, MarkShape::Target),
        false => branch("main", AgentState::Working, MarkShape::Arc),
    };
    let name = SharedString::from(project.unwrap_or_else(|| "shop".to_owned()));
    let project = row()
        .rounded(trunkr_ui::rpx(ROUND))
        .bg(hsla(crate::theme::style(cx).active_tab.unwrap_or(t.bg_active)))
        .child(icon(icons::FOLDER, 12.0).text_color(hsla(t.text_dim)))
        .child(cut_text("first-steps-small-project", name).flex_1().min_w(px(0.0)));
    let m = crate::account::button_model(cx);
    let avatar = crate::account::avatar(m.initial, None, 16.0, 9.0, t);
    let account = row()
        .child(avatar)
        .child(cut_text("first-steps-small-account", m.name).flex_1().min_w(px(0.0)));
    div()
        .flex_none()
        .w(px(122.0))
        .p(px(5.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .rounded(trunkr_ui::rpx(ROUND))
        .bg(hsla(t.bg))
        .relative()
        .children(filled(&crate::theme::style(cx).sidebar, Corners::all(trunkr_ui::rpx(ROUND))))
        .child(ring(Part::Project, project))
        .child(first)
        .child(ring(Part::Branch, branch("fix/header", AgentState::Done, MarkShape::Dot)))
        .child(div().flex_1())
        .child(ring(Part::Account, account))
}

/// A pane's card: its header and what its terminal says, a line each in one of the theme's colours.
fn pane(
    lead: AnyElement,
    name: &'static str,
    lines: Vec<(Rgb, &'static str)>,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let (themes, now) = settings::theme_rows(cx);
    let term = settings::colours(&themes[now].1, cx).map_or(t.bg, |p| ink(p.terminal.background));
    let top = trunkr_ui::rpx(ROUND);
    let corners = Corners { top_left: top, top_right: top, ..Corners::all(px(0.0)) };
    let header = div()
        .h(px(24.0))
        .px(px(7.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .bg(hsla(t.bg))
        .relative()
        .children(filled(&crate::theme::style(cx).pane_header, corners))
        .child(lead)
        .child(div().truncate().child(name));
    let lines = lines.into_iter().map(|(colour, text)| {
        div().min_h(px(15.0)).text_color(hsla(ink(colour).readable_on(term))).child(text)
    });
    let said = div()
        .flex_1()
        .p(px(8.0))
        .flex()
        .flex_col()
        .gap(px(3.0))
        .bg(hsla(term))
        .font_family(trunkr_ui::mono_font())
        .text_size(px(10.0))
        .children(lines);
    div()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .rounded(trunkr_ui::rpx(ROUND))
        .overflow_hidden()
        .child(header)
        .child(said)
}

fn ink(colour: Rgb) -> Rgba {
    Rgba::hex(colour.to_hex())
}

/// The colours of the theme's terminal: its text, and the sixteen.
fn terminal(cx: &App) -> (Rgb, [Rgb; 16]) {
    let (themes, now) = settings::theme_rows(cx);
    let palette = settings::colours(&themes[now].1, cx);
    let palette = palette.unwrap_or(trunkr_core::theme_file::Palette::builtin(Default::default()));
    (palette.terminal.foreground, palette.terminal.ansi)
}

fn agent_pane(agent: Option<&'static AgentDef>, waits: bool, t: &ChromeTheme, cx: &App) -> Div {
    let (text, ansi) = terminal(cx);
    let (lead, name) = match agent {
        Some(def) => (icons::agent_mark(def.id, 12.0, icons::agent_colour(def.id, t)), def.name),
        None => {
            (icon(icons::AGENT, 12.0).text_color(hsla(t.text_dim)).into_any_element(), "Your agent")
        }
    };
    let last = if waits { (ansi[3], "May I run the tests?") } else { (ansi[2], "Working\u{2026}") };
    let lines = vec![
        (text, "> Fix the header"),
        (ansi[4], "Reads header.css"),
        (ansi[5], "Edits 2 files"),
        last,
    ];
    pane(lead, name, lines, t, cx)
        .when(waits, |d| d.border_1().border_color(hsla(t.state(AgentState::NeedsYou.color()))))
}

fn shell_pane(t: &ChromeTheme, cx: &App) -> Div {
    let (text, ansi) = terminal(cx);
    let lead = icon(icons::SHELL, 12.0).text_color(hsla(t.text_dim)).into_any_element();
    let lines = vec![(text, "$ npm test"), (ansi[2], "12 passed"), (text, "$")];
    pane(lead, "Terminal", lines, t, cx)
}
