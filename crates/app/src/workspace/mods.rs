//! The workspace's side of the mods (#941, `crate::mods`): what they read (every agent, the
//! active tab and the folder their commands run in) and the toasts they leave.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AvailableSpace, Context, Div, ElementId, FocusHandle, FontWeight, IntoElement,
    SharedString, Stateful, Window, div, prelude::*, px, relative,
};
use manifold_core::agent_tools::Outcome;
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::flags::Flags;
use manifold_core::seen_text::SeenText;
use manifold_core::window_layout::Block;
use manifold_mods::motion::{Motion, Property};
use manifold_mods::view::{Align, Colour, Look, Node, Role};
use manifold_pulse::Status;
use manifold_pulse::display::{RowStatus, is_agent, status_parts};
use manifold_pulse::inbox::build_inbox;
use manifold_ui::{Button, ButtonVariant, MarkShape, Pressed, Size, Tip, cut_text, hsla, shadow};
use serde_json::json;

use manifold_core::layout::{self, PaneId};
use manifold_core::layout_look::{HeaderAt, HeaderShow};

use super::Workspace;
use super::agent_asks::READ_FIRST;
use super::mod_canvas::{self, Pictures};
use super::mod_motion::{Kind, moving};
use super::side_panel::SideTab;
use crate::agent_pane::ASK_GUARD;
use crate::agent_tools::Reply;
use crate::mods::{self, AgentNow, Card, State};
use crate::pulse::PulseSettings;
use manifold_mods::trust::Origin;

/// A mod's card in the stack at the top right, as wide as an agent's.
const CARD_WIDTH: f32 = 268.0;

/// The padding of a mod's tab, and of its view in a float.
const TAB_PAD: f32 = 12.0;

/// How long a check waits for a frame to measure the view in: none comes to a minimised window.
const SIZE_WAIT: Duration = Duration::from_secs(2);

const NOT_MEASURED: &str = "\nIts size was not measured: the window is not drawn now.";

/// A view to measure in the next frame (#1170), and the answer that waits for its size.
pub(super) struct SizeWanted {
    id: String,
    view: Node,
    text: String,
    /// The floats that hold the mod: the layout's id, and the float's width and height.
    floats: Vec<(String, f32, f32)>,
    reply: Reply,
    /// Which check asked: its own timeout answers it, no other's.
    asked: Rc<()>,
}

/// The most boxes of a view a check measures, and the most it names.
const MAX_BOXES: (usize, usize) = (200, 5);

/// The parts of `view` that set a width of their own and hold text, which that width can cut.
fn boxes<'a>(view: &'a Node, out: &mut Vec<(&'a Node, &'a Look, f32)>) {
    if out.len() >= MAX_BOXES.0 {
        return;
    }
    if let Node::Styled(part, look) = view
        && let Some(width) = look.width.filter(|_| has_text(part))
    {
        out.push((part, look, width));
    }
    inside(view).iter().for_each(|part| boxes(part, out));
}

fn has_text(view: &Node) -> bool {
    matches!(view, Node::Text { .. } | Node::Button { .. } | Node::Badge(_))
        || inside(view).iter().any(has_text)
}

/// The parts `view` holds.
fn inside(view: &Node) -> &[Node] {
    match view {
        Node::Column(parts) | Node::Row(parts) | Node::Frames { frames: parts, .. } => parts,
        Node::Moving(part, _) | Node::Styled(part, _) => std::slice::from_ref(part),
        _ => &[],
    }
}

/// What a check says of a view that takes `size`: the size, and each of `floats` with less room
/// than that.
fn size_lines(size: (f32, f32), floats: &[(String, f32, f32)]) -> String {
    // A float's border, its tab's padding, and the grip along its top.
    let (across, down) = (2.0 * TAB_PAD + 2.0, 2.0 * TAB_PAD + 2.0 + super::floats::GRIP);
    let (w, h) = (size.0.ceil(), size.1.ceil());
    let mut text = format!(
        "\nIts view takes {w:.0} × {h:.0} px as it starts; a float needs {across:.0} px \
        more across and {down:.0} px more down."
    );
    for (layout, width, height) in floats {
        if w > width - across || h > height - down {
            text.push_str(&format!(
                "\nDoes not fit: the float in layout \"{layout}\" is {width:.0} × {height:.0} px. \
                Make it larger or the view smaller."
            ));
        }
    }
    text
}

/// A mod's card on screen (#941, #1020): someone else's mod's notice or a synced one's confirm,
/// and what guards its yes as an agent's card is guarded (#680, #919).
pub(super) struct ModAsk {
    card: Card,
    /// When it came up, or its text last changed: a press sooner was meant for what was there.
    shown: Instant,
    /// What of its text has been on screen: its yes takes a press only once all of it was.
    seen: Rc<RefCell<SeenText>>,
    /// The buttons' focus, no Tab stops: no key meant for something else reaches them.
    no: FocusHandle,
    yes: FocusHandle,
}

/// An agent's state as a mod reads it.
pub(super) fn state_word(status: RowStatus) -> &'static str {
    match status {
        RowStatus::Approval | RowStatus::Pulse(Status::Waiting) => "needsYou",
        RowStatus::Pulse(Status::Working) => "working",
        RowStatus::Pulse(Status::Done) => "done",
        RowStatus::Pulse(Status::Exited) => "exited",
        RowStatus::Pulse(Status::Idle) => "idle",
    }
}

impl Workspace {
    /// `check_mod` for mod `id`: checked off the UI thread (its start may take its whole fuel),
    /// then its view measured in the next frame, so the agent hears when it does not fit (#1170).
    pub(super) fn check_mod(&mut self, id: String, reply: Reply, cx: &mut Context<Self>) {
        let Some(check) = mods::checker(cx, id.clone()) else {
            let _ = reply.try_send(Outcome::error(mods::NO_MODS));
            return;
        };
        cx.spawn(async move |this, cx| {
            let (outcome, view) = cx.background_spawn(async move { check() }).await;
            let Some(view) = view else {
                let _ = reply.try_send(outcome);
                return;
            };
            let wanted = this.update(cx, |ws, cx| {
                crate::layout_files::look_now(cx);
                let floats = floats_of(&id, cx);
                let (text, asked) = (outcome.text, Rc::new(()));
                let wanted = SizeWanted { id, view, text, floats, reply, asked: asked.clone() };
                ws.mod_sizes.push(wanted);
                cx.notify();
                asked
            });
            let Ok(asked) = wanted else { return };
            cx.background_executor().timer(SIZE_WAIT).await;
            let _ = this.update(cx, |ws, _| {
                // No frame came: the answer goes without the size.
                let mine = |w: &SizeWanted| Rc::ptr_eq(&w.asked, &asked);
                if let Some(at) = ws.mod_sizes.iter().position(mine) {
                    let SizeWanted { text, reply, .. } = ws.mod_sizes.remove(at);
                    let _ = reply.try_send(Outcome::ok(text + NOT_MEASURED));
                }
            });
        })
        .detach();
    }

    /// Measures the views [`Workspace::check_mod`] waits for and answers it: an element that draws
    /// nothing, as a view has a size only while a frame is laid out.
    pub(super) fn render_mod_sizes(&mut self, t: &ChromeTheme) -> Option<AnyElement> {
        let wanted = std::mem::take(&mut self.mod_sizes);
        if wanted.is_empty() {
            return None;
        }
        let t = *t;
        let measure = move |_, window: &mut Window, cx: &mut gpui::App| {
            for SizeWanted { id, view, text, floats, reply, .. } in wanted {
                // Ids of its own: it may be drawn in its tab too.
                let mut ids = Ids::new(&format!("{id}-size"), None);
                let mut measured = |part: AnyElement| {
                    let whole = gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                    let part = div().text_size(px(tokens::UI_FONT_SM)).child(part);
                    let size = part.into_any_element().layout_as_root(whole, window, cx);
                    (f32::from(size.width), f32::from(size.height))
                };
                let mut said = size_lines(measured(node(&view, &mut ids, &t)), &floats);
                let mut narrow = Vec::new();
                boxes(&view, &mut narrow);
                // Each again without its width: what its texts take.
                let narrow = narrow.into_iter().filter_map(|(part, look, width)| {
                    let free = Look { width: None, ..look.clone() };
                    let needs = measured(styled(part, &free, &mut ids, &t)).0;
                    (needs > width + 0.5).then(|| (part.kind(), width, needs.ceil()))
                });
                for (kind, width, needs) in narrow.take(MAX_BOXES.1) {
                    said.push_str(&format!(
                        "\nCut: a {kind} of width {width} holds text that needs {needs:.0} px."
                    ));
                }
                let _ = reply.try_send(Outcome::ok(text + &said));
            }
        };
        let canvas = gpui::canvas(measure, |_, _, _, _| ()).absolute().size_0();
        Some(canvas.into_any_element())
    }

    /// Hands the mods what they read, where it changed since they last heard: on each frame, so
    /// an agent's new state reaches them as it reaches the panel. Once the frame is drawn: a
    /// global changed while drawing would wake no one.
    pub(super) fn feed_mods(&mut self, cx: &mut Context<Self>) {
        if !cx.has_global::<mods::Mods>() {
            return;
        }
        let agents = self.agents_now(cx);
        self.feed_pane_copies(&agents, cx);
        // The mods' overlays, windows and parts (#1023).
        let slots = self.wanted_slots(cx);
        cx.defer(move |cx| mods::set_slots(cx, slots));
        let folder = self.pane_folder(self.active);
        let branch = self.panes.get(&self.active).and_then(|p| p.git.branch());
        let workspace = json!({
            "name": self.tabs.shown_title(self.tabs.active_index()),
            "folder": folder.as_deref().map(|f| f.to_string_lossy()),
            "branch": branch,
        });
        // The shipped mods the layout names: only they run (#1027). A part's or the panes'
        // header's mod is named as a block's is (#1057).
        let named = manifold_core::shipped::MODS.iter().map(|item| item.id);
        let mut named: std::collections::BTreeSet<String> =
            named.filter(|id| self.layout.names_mod(id)).map(str::to_owned).collect();
        // A copy placed as a block with nothing of its own to show shows its shipped original
        // instead (#1049). A part or the panes' header draws no stand-in, so a copy named only
        // there starts none (#1122).
        let placed =
            |id: &str| self.layout.places(&manifold_core::window_layout::Block::Mod(id.into()));
        named.extend(mods::originals_wanted(cx, placed));
        // Read while any mod runs: a copy of a shipped one, or the user's own, reads it too.
        let running = mods::any_running(cx);
        self.feed_prompts(running, cx);
        let forwards = running && Flags::this_build().port_forwards;
        cx.defer(move |cx| {
            mods::set_named(cx, named);
            if forwards {
                let now = super::settings::forwards::forwards_for_mods(cx);
                mods::set_part(cx, "forwards", now);
            }
            mods::set_context(cx, agents, workspace, folder);
        });
    }

    /// Every pane with an agent, as the mods read them: the ones that want the user first, in the
    /// inbox's order, then the ones at rest.
    fn agents_now(&self, cx: &Context<Self>) -> Vec<AgentNow> {
        let telemetry = cx.try_global::<PulseSettings>().is_some_and(PulseSettings::telemetry);
        let now = manifold_ui::mono_ms();
        self.with_inbox_panes(cx, |panes| {
            let rows = build_inbox(panes).map(|inbox| inbox.rows).unwrap_or_default();
            let agents = panes.iter().filter_map(|pane| {
                let pulse = pane.pulse.filter(|pulse| is_agent(Some(*pulse)))?;
                let name = pane.pane_name.unwrap_or("Terminal");
                let held = layout::pane_of(pane.leaf_id).and_then(|id| self.state_held(id, now));
                Some(AgentNow {
                    id: pane.leaf_id.to_owned(),
                    name: name.to_owned(),
                    // A tab named as its pane (#976) is not said again.
                    tab: if pane.tab_title == name { "" } else { pane.tab_title }.to_owned(),
                    agent: pulse.agent.label().to_owned(),
                    state: state_word(RowStatus::of(pulse)),
                    detail: status_parts(pulse, telemetry)[1..].join(" \u{b7} "),
                    held: held.unwrap_or_default(),
                })
            });
            let mut agents: Vec<_> = agents.collect();
            // Stable: the tab order stands among the ones at rest.
            let place = |id: &str| rows.iter().position(|r| r.leaf_id == id);
            agents.sort_by_key(|agent| place(&agent.id).unwrap_or(usize::MAX));
            agents
        })
    }

    /// A mod changed: its tab draws again, what went wrong shows once as a toast, and its card
    /// comes, goes or shows its newer files.
    pub(super) fn mods_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for line in mods::take_toasts(cx) {
            manifold_ui::toast_refused(window, cx, line);
        }
        // #1158: what Customise wrote is not marked in the saved settings: its agent ends.
        self.stop_unmarked_customise(cx);
        self.close_ended_overlays(cx);
        self.take_mod_said(window, cx);
        for (act, args) in mods::take_acts(cx) {
            if act.starts_with("smoke.") {
                self.smoke_act(act, &args, window, cx);
            } else if act == "prompts.use" {
                self.prompts_act(&args, window, cx);
            } else if act.starts_with("forwards.") {
                self.forwards_act(act, &args, window, cx);
            }
        }
        let mut cards = mods::cards(cx);
        let mut asks = std::mem::take(&mut self.mod_asks);
        let before = asks.len();
        // A card that stays keeps what was seen of it while it says the same.
        asks.retain(|a| cards.contains(&a.card));
        cards.retain(|c| !asks.iter().any(|a| a.card == *c));
        let moved = asks.len() != before || !cards.is_empty();
        for card in cards {
            let (no, yes) = (cx.focus_handle().tab_stop(false), cx.focus_handle().tab_stop(false));
            let seen = Rc::default();
            asks.push(ModAsk { card, shown: Instant::now(), seen, no, yes });
        }
        asks.sort_by(|a, b| a.card.id.cmp(&b.card.id));
        self.mod_asks = asks;
        // A card came or went: the others moved under the pointer, and wait again (the agents'
        // too, in a stack scrolled to its end).
        if moved {
            self.asks_moved();
        }
        cx.notify();
    }

    /// The window came to the front: a card's yes waits again, as an agent's does.
    pub(super) fn mod_asks_wait(&mut self) {
        let now = Instant::now();
        self.mod_asks.iter_mut().for_each(|a| a.shown = now);
    }

    /// A click on a button of mod `id`'s card: Turn on (`yes`) or No.
    /// Too soon after it came up, while the window is not in front, or a yes before all of its
    /// text was on screen: nothing.
    fn press_mod(&mut self, id: &str, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.mod_asks.iter().find(|a| a.card.id == id) else { return };
        let unread = !ask.seen.borrow().whole();
        if !window.is_window_active() || ask.shown.elapsed() < ASK_GUARD || (yes && unread) {
            return;
        }
        let card = ask.card.clone();
        let done = if yes {
            mods::allow(cx, &card)
        } else {
            mods::refuse(cx, &card.id);
            Ok(())
        };
        match done {
            // A mod turned on opens its tab, where Files' place is, unless the layout shows it.
            Ok(()) if yes && !super::side_panel::placed_mod(&self.layout, &card.id, cx) => {
                self.show_place_of(SideTab::Files);
                self.side.mod_tab = Some(card.id);
            }
            Ok(()) => {}
            Err(why) => manifold_ui::toast_refused(window, cx, why),
        }
        self.mods_changed(window, cx);
    }

    /// The mods' cards, for the stack at the top right, in the base theme's colours (#815: what an
    /// agent wrote asks for a yes).
    pub(super) fn mod_cards(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let asks: Vec<(Card, Rc<RefCell<SeenText>>, FocusHandle, FocusHandle)> = self
            .mod_asks
            .iter()
            .map(|a| (a.card.clone(), a.seen.clone(), a.no.clone(), a.yes.clone()))
            .collect();
        asks.into_iter()
            .map(|(card, seen, no, yes)| {
                let place = match super::side_panel::placed_mod(&self.layout, &card.id, cx) {
                    true => manifold_core::window_layout::PLACED_MOD,
                    false => self.layout.mod_place(),
                };
                mod_card(card, place, seen, &no, &yes, cx)
            })
            .collect()
    }
}

/// What every notice says (#1020): Manifold does not review
/// a mod's code, and it is not held to what the scan finds.
pub(super) const NOT_REVIEWED: &str =
    "Runs with your rights: not sandboxed, not reviewed by Manifold";

/// Mod `card`'s title and lines: where it came from, [`NOT_REVIEWED`], what the code scan
/// found, then where the layout in use shows it (`place`, #993).
fn card_text(card: &Card, place: &str) -> (String, Vec<String>) {
    let title = match card.origin {
        Origin::Sync => format!("Synced mod: {}", card.name),
        Origin::Unknown => format!("Origin unknown: {}", card.name),
        Origin::Gallery => format!("From the gallery: {}", card.name),
        // Customise's mods wait in its drawer, the user's own get no card.
        Origin::Link | Origin::Own | Origin::Customise => format!("From a link: {}", card.name),
    };
    let mut lines = vec![NOT_REVIEWED.to_owned()];
    if card.lines.is_empty() {
        lines.push("Found nothing beyond drawing".into());
    }
    lines.extend(card.lines.iter().cloned());
    lines.push(place.to_owned());
    (title, lines)
}

/// Mod `card`'s card: where it came from and where it draws (`place`), one line for each thing
/// it reaches, and its two buttons.
fn mod_card(
    card: Card,
    place: &'static str,
    seen: Rc<RefCell<SeenText>>,
    no: &FocusHandle,
    yes: &FocusHandle,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let base = crate::theme::asking_chrome(cx);
    let t = &base;
    let (title, lines) = card_text(&card, place);
    let (act, not) = ("Turn on", "No");
    let line = |text: String| {
        div()
            .text_size(px(tokens::UI_FONT_SM))
            .line_height(relative(1.45))
            .text_color(hsla(t.text_dim))
            .child(text)
    };
    let unread = !seen.borrow().whole();
    let id = card.id.clone();
    let button = |label: &'static str, focus: &FocusHandle, is_yes: bool| {
        let variant = if is_yes { ButtonVariant::Primary } else { ButtonVariant::Standard };
        let key = SharedString::from(format!("mod-ask-{id}-{label}"));
        let of = id.clone();
        let button = Button::new(ElementId::Name(key.clone()), label)
            .chrome(base)
            .variant(variant)
            .size(Size::Compact)
            .disabled(is_yes && unread)
            .focus_handle(focus)
            .on_press(cx.listener(move |ws, _, window, cx| ws.press_mod(&of, is_yes, window, cx)));
        let button = if is_yes && unread {
            let tip = ElementId::Name(format!("{key}-tip").into());
            Tip::new(tip, READ_FIRST, button).chrome(base).into_any_element()
        } else {
            button.into_any_element()
        };
        // The selector lets the window tests click it as the user does.
        div().debug_selector(move || key.to_string()).child(button)
    };
    let probe = gpui::canvas(
        move |area, window, _| {
            let shown = window.content_mask().bounds.intersect(&area);
            let top = f32::from(shown.top() - area.top());
            let bottom = top + f32::from(shown.size.height);
            if seen.borrow_mut().saw(top, bottom, f32::from(area.size.height)) {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let text = div()
        .relative()
        .child(
            div()
                .mb(px(6.0))
                .text_size(px(tokens::UI_FONT_LG))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(1.35))
                .text_color(hsla(t.text))
                .child(title),
        )
        .children(lines.into_iter().map(line))
        .child(probe);
    let buttons = div()
        .mt(px(14.0))
        .flex()
        .flex_none()
        .justify_end()
        .gap(px(8.0))
        .child(button(not, no, false))
        .child(button(act, yes, true));
    div()
        .id(ElementId::Name(format!("mod-ask-card-{}", card.id).into()))
        .debug_selector({
            let id = card.id.clone();
            move || format!("mod-ask-card-{id}")
        })
        .block_mouse_except_scroll()
        // A press never moves the keyboard here: it stays where the user types.
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .w(px(CARD_WIDTH))
        .px(px(16.0))
        .py(px(14.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border_active))
        .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
        .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
        .child(text)
        .child(buttons)
}

impl Workspace {
    /// The panes the layout's pane header mod is drawn on (#1022): the active tab's terminal and
    /// agent panes, each with what its copy knows of it (`manifold.props().pane`). Without a
    /// header, or while a page covers the panes, every copy ends.
    fn feed_pane_copies(&self, agents: &[AgentNow], cx: &mut Context<Self>) {
        let header = self.layout.frame.header.as_ref().filter(|_| self.page.is_none());
        let want = header.map(|header| {
            let panes = match self.maximized_in_tab() {
                Some(id) => vec![id],
                None if self.tabs.count() == 0 => Vec::new(),
                None => layout::panes(self.tabs.active()),
            };
            let tab = self.tabs.shown_title(self.tabs.active_index()).to_owned();
            let panes = panes.into_iter().filter(|&id| self.draws_pane_mod(id));
            let props = |id: PaneId| {
                let leaf = layout::leaf_id(id);
                let state = agents.iter().find(|a| a.id == leaf).map(|a| a.state);
                let name = self.pane_label(id).to_string();
                let active = id == self.active;
                json!({ "pane": { "id": leaf, "name": name, "tab": tab, "active": active,
                    "state": state } })
            };
            (header.id.clone(), panes.map(|id| (id, props(id))).collect::<Vec<_>>())
        });
        cx.defer(move |cx| {
            mods::set_pane_copies(cx, want.as_ref().map(|(id, panes)| (id.as_str(), panes.clone())))
        });
    }

    /// Whether pane `id`'s card draws the layout's pane header mod: a terminal's or an agent's.
    pub(super) fn draws_pane_mod(&self, id: PaneId) -> bool {
        !self.is_browser(id) && !self.is_block(id)
    }

    /// The layout's pane header mod on pane `id` (#1022): its copy's view in a bar, and where
    /// the layout puts it. `None` without one, while no copy runs there (the mod is missing,
    /// off or failed), or while it shows on hover and the pointer is not on the pane.
    pub(super) fn pane_mod_bar(
        &self,
        id: PaneId,
        t: &ChromeTheme,
        cx: &gpui::App,
    ) -> Option<(Div, HeaderAt, HeaderShow)> {
        let header = self.layout.frame.header.as_ref()?;
        if header.show == HeaderShow::Hover && self.header_hover != Some(id) {
            return None;
        }
        if !mods::copy_runs(cx, &header.id, id) {
            return None;
        }
        let pane = id;
        let body = match mods::copy_view(cx, &header.id, pane) {
            Some(view) => {
                let at = Some(mods::CopyAt::Pane(pane));
                node(&view, &mut Ids::drawing(&header.id, at, &view, cx), t)
            }
            None => div().into_any_element(),
        };
        let line = manifold_ui::line();
        let bar = div()
            .debug_selector(move || format!("pane-mod-{id}"))
            .flex()
            .flex_none()
            .items_center()
            .min_h(px(24.0))
            .px(px(8.0))
            .py(px(3.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border_color(hsla(t.border_soft()))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .map(|d| match header.at {
                HeaderAt::Top => d.border_b(line),
                HeaderAt::Bottom => d.border_t(line),
            })
            .child(body);
        Some((bar, header.at, header.show))
    }

    /// The pointer came onto pane `id`'s card or left it (`on`), while the layout's pane header
    /// shows on hover (#1022).
    pub(super) fn hover_pane(&mut self, id: PaneId, on: bool, cx: &mut Context<Self>) {
        let next = if on {
            Some(id)
        } else if self.header_hover == Some(id) {
            None
        } else {
            return;
        };
        if self.header_hover != next {
            self.header_hover = next;
            cx.notify();
        }
    }
}

/// A mark's agent state as the pane header draws it.
fn status_of(state: &str) -> RowStatus {
    RowStatus::Pulse(match state {
        "working" => Status::Working,
        "needsYou" => Status::Waiting,
        "done" => Status::Done,
        "exited" => Status::Exited,
        _ => Status::Idle,
    })
}

/// What mod `id`'s tab shows: its view drawn with the theme's parts, or the line it failed with.
/// What the place of mod `id` says while it shows no view: a mod Customise wrote shows only
/// after the drawer's yes (#1169), and its place says so.
pub(super) fn placeholder(id: &str, cx: &gpui::App) -> &'static str {
    if mods::waits_in_drawer(cx, id) { mods::WAITS_FOR_TURN_ON } else { "Nothing shown yet" }
}

pub(super) fn render_mod_tab(id: &str, t: &ChromeTheme, cx: &gpui::App) -> AnyElement {
    let own = cx.try_global::<mods::Mods>().and_then(|m| m.mods.get(id));
    // A copy that never ran shows the mod it was copied from: Manifold's shipped part for a
    // duplicated one (#1049).
    let from = mods::stand_in(id, cx);
    let drawn = from.as_deref().unwrap_or(id);
    let m = cx.try_global::<mods::Mods>().and_then(|m| m.mods.get(drawn));
    let body = match m.map(|m| (&m.state, &m.view)) {
        Some((State::Error(line), _)) => {
            cut_text(ElementId::Name(format!("mod-error-{id}").into()), line.clone())
                .text_color(hsla(t.danger))
                .into_any_element()
        }
        Some((_, Some(view))) => node(view, &mut Ids::drawing(drawn, None, view, cx), t),
        _ => cut_text(ElementId::Name(format!("mod-waits-{id}").into()), placeholder(id, cx))
            .text_color(hsla(t.text_faint))
            .into_any_element(),
    };
    // One line says why over what shows instead (#1049): the last good version, or the original
    // that stands in for a copy.
    let why = match (&from, own) {
        (Some(_), Some(own)) => match &own.state {
            State::Error(line) => Some(line.clone()),
            _ => own.read.as_ref().err().cloned(),
        },
        _ => own.and_then(|m| m.kept().map(str::to_owned)),
    };
    let kept = why.map(|line| {
        let selector = format!("mod-kept-{id}");
        div()
            .debug_selector(move || selector)
            .mb(px(8.0))
            .text_color(hsla(t.warning))
            .child(cut_text(ElementId::Name(format!("mod-kept-{id}").into()), line))
    });
    div()
        .id(ElementId::Name(format!("mod-tab-{id}").into()))
        .debug_selector({
            let id = id.to_owned();
            move || format!("mod-tab-{id}")
        })
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .p(px(TAB_PAD))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .children(kept)
        .child(body)
        .into_any_element()
}

/// The floats that hold mod `id`, in every layout file that reads: its layout's id, and its size.
fn floats_of(id: &str, cx: &gpui::App) -> Vec<(String, f32, f32)> {
    let Some(files) = cx.try_global::<crate::layout_files::LayoutFiles>() else {
        return Vec::new();
    };
    let block = Block::Mod(id.to_owned());
    let mut found = Vec::new();
    for (layout, read) in &files.look.good {
        for float in read.nodes().iter().flat_map(|node| &node.floats) {
            if float.place().block == block {
                found.push((layout.clone(), float.width, float.height));
            }
        }
    }
    found
}

/// The ids of a mod's parts within a scope (the mod's id and where its copy is, or a moving part's
/// own, whose parts are drawn later): texts and buttons numbered in the order they are drawn, a
/// moving part named by its place in the tree, as what it keeps must stay its own from one view to
/// the next.
pub(super) struct Ids {
    mod_id: Rc<str>,
    /// Its copy on a pane (#1022) or in a slot (#1023), which a click reaches; `None`: its tab. It
    /// is in the scope too: two copies share no id, so no motion either.
    at: Option<mods::CopyAt>,
    scope: String,
    n: u32,
    /// Where in the tree the part being drawn is: `-row2-mark1`, the first mark of the second row.
    place: String,
    /// The SVG pictures the view's canvases draw, from the mod's files.
    pictures: Pictures,
}

impl Ids {
    pub(super) fn new(mod_id: &str, at: Option<mods::CopyAt>) -> Self {
        let scope = match &at {
            Some(at) => format!("{mod_id}-{}", at.word()),
            None => mod_id.to_owned(),
        };
        let pictures = Pictures::default();
        Self { mod_id: mod_id.into(), at, scope, n: 0, place: String::new(), pictures }
    }

    /// Mod `mod_id`'s ids for drawing `view` at `at`, with the pictures its canvases show.
    pub(super) fn drawing(
        mod_id: &str,
        at: Option<mods::CopyAt>,
        view: &Node,
        cx: &gpui::App,
    ) -> Self {
        let m = cx.try_global::<mods::Mods>().and_then(|m| m.mods.get(mod_id));
        let files = m.and_then(|m| m.read.as_ref().ok()).map(|l| &l.files);
        let pictures = mod_canvas::pictures(mod_id, view, files);
        Self { pictures, ..Self::new(mod_id, at) }
    }

    fn next(&mut self, what: &str) -> String {
        self.n += 1;
        format!("mod-{}-{what}-{}", self.scope, self.n)
    }

    /// The moving part being drawn.
    fn moving(&self) -> String {
        format!("mod-{}-move{}", self.scope, self.place)
    }

    /// The ids within a moving part, which `moving` named.
    fn within(&self, key: &str) -> Self {
        let scope = key.strip_prefix("mod-").unwrap_or(key).to_owned();
        let pictures = self.pictures.clone();
        let (mod_id, at) = (self.mod_id.clone(), self.at.clone());
        Self { mod_id, at, scope, n: 0, place: String::new(), pictures }
    }
}

/// The parts of a column or a row. Each one's place is counted among those of its kind, the moving
/// ones apart: a text or a row more before a progress leaves it the same progress.
fn nodes(parts: &[Node], ids: &mut Ids, t: &ChromeTheme) -> Vec<AnyElement> {
    let mut counts: HashMap<(&str, bool), u32> = HashMap::new();
    let here = ids.place.len();
    let mut drawn = Vec::with_capacity(parts.len());
    for part in parts {
        // A look's box goes around its motion: what moves is inside it.
        let inner = match part {
            Node::Styled(inner, _) => &**inner,
            part => part,
        };
        let moves = matches!(inner, Node::Moving(..) | Node::Frames { .. });
        let n = counts.entry((part.kind(), moves)).or_default();
        *n += 1;
        ids.place.push_str(&format!("-{}{n}", part.kind()));
        drawn.push(node(part, ids, t));
        ids.place.truncate(here);
    }
    drawn
}

/// Manifold's own icon of a name a mod may give (`manifold_mods::view::ICONS`).
pub(crate) fn mod_icon(name: &str) -> Option<&'static [u8]> {
    use crate::icons as i;
    Some(match name {
        "activity" => i::ACTIVITY,
        "agent" => i::AGENT,
        "back" => i::BACK,
        "bolt" => i::BOLT,
        "branch" => i::BRANCH,
        "checklist" => i::CHECKLIST,
        "chevron" => i::CHEVRON,
        "close" => i::CLOSE,
        "copy" => i::COPY,
        "file" => i::FILE,
        "folder" => i::FOLDER,
        "forward" => i::FORWARD,
        "globe" => i::GLOBE,
        "home" => i::HOME,
        "layout" => i::LAYOUT,
        "link" => i::LINK,
        "lock" => i::LOCK,
        "maximize" => i::MAXIMIZE,
        "more" => i::MORE,
        "note" => i::NOTE,
        "office" => i::OFFICE,
        "panel-left" => i::PANEL_LEFT,
        "panel-right" => i::PANEL_RIGHT,
        "plus" => i::PLUS,
        "prompt" => i::PROMPT,
        "queue" => i::QUEUE,
        "reload" => i::RELOAD,
        "search" => i::SEARCH,
        "server" => i::SERVER,
        "shell" => i::SHELL,
        "window" => i::WINDOW,
        "wrench" => i::WRENCH,
        _ => return None,
    })
}

/// A colour a mod gave: a theme role is read from the theme in use, so it follows a switch.
fn colour_of(colour: Colour, t: &ChromeTheme) -> manifold_core::chrome::Rgba {
    let state = |s: Status| t.state(s.color());
    match colour {
        Colour::Rgb(rgb) => manifold_core::chrome::Rgba::hex(rgb),
        Colour::Role(role) => match role {
            Role::Text => t.text,
            Role::Dim => t.text_dim,
            Role::Faint => t.text_faint,
            Role::Accent => t.accent,
            Role::Danger => t.danger,
            Role::Warning => t.warning,
            Role::Surface => t.bg,
            Role::Raised => t.bg_elev,
            Role::Line => t.border_soft(),
            Role::Working => state(Status::Working),
            Role::NeedsYou => state(Status::Waiting),
            Role::Done => state(Status::Done),
            Role::Idle => state(Status::Idle),
            Role::Exited => state(Status::Exited),
        },
    }
}

/// One part of a mod's view.
pub(super) fn node(node: &Node, ids: &mut Ids, t: &ChromeTheme) -> AnyElement {
    drawn(node, None, ids, t)
}

/// The group every row of a mod's view is: a `hoverOnly` part shows while the nearest one is
/// under the pointer.
const ROW_GROUP: &str = "mod-row";

/// A `scroll` column (#1048): a list that draws only the rows on screen, each as tall as the
/// first.
fn scrolling(parts: &[Node], look: &Look, ids: &mut Ids, t: &ChromeTheme) -> AnyElement {
    let key = ids.next("list");
    // shortcut: the rows are copied on every draw (a frame of scrolling too); share the view's
    // parts (an `Arc` in `manifold_mods::view`) if a list of tens of thousands stutters.
    let (rows, t, mod_id, at) = (Rc::new(parts.to_vec()), *t, ids.mod_id.clone(), ids.at.clone());
    let pictures = ids.pictures.clone();
    let scope = key.strip_prefix("mod-").unwrap_or(&key).to_owned();
    let gap = look.gap.unwrap_or(0.0);
    let selector = key.clone();
    gpui::uniform_list(ElementId::Name(key.into()), rows.len(), move |range, _, _| {
        range
            .map(|ix| {
                // Each row's parts are named within it, so a row keeps its ids as the list scrolls.
                let scope = format!("{scope}-r{ix}");
                let (mod_id, at, pictures) = (mod_id.clone(), at.clone(), pictures.clone());
                let mut ids = Ids { mod_id, at, scope, n: 0, place: String::new(), pictures };
                div().pb(px(gap)).child(self::node(&rows[ix], &mut ids, &t)).into_any_element()
            })
            .collect::<Vec<_>>()
    })
    .debug_selector(move || selector)
    .flex_1()
    .min_h(px(0.0))
    .into_any_element()
}

/// A row's or a column's parts, `gap` apart and placed across it by `align`.
fn line(
    parts: &[Node],
    row: bool,
    look: Option<&Look>,
    ids: &mut Ids,
    t: &ChromeTheme,
) -> AnyElement {
    if let Some(look) = look.filter(|l| l.scroll && !row) {
        return scrolling(parts, look, ids, t);
    }
    let parts = nodes(parts, ids, t);
    let gap = look.and_then(|l| l.gap).unwrap_or(6.0);
    let d = div().flex().gap(px(gap)).min_w(px(0.0));
    let d = if row { d.flex_row().items_center().group(ROW_GROUP) } else { d.flex_col() };
    let d = match look.and_then(|l| l.align) {
        Some(Align::Start) => d.items_start(),
        Some(Align::Center) => d.items_center(),
        Some(Align::End) => d.items_end(),
        None => d,
    };
    d.children(parts).into_any_element()
}

/// A part with its look (#1047): what the part itself takes (a text's colour, a row's gap) goes
/// in, the rest (size, padding, background, tip) onto a box around it.
fn styled(part: &Node, look: &Look, ids: &mut Ids, t: &ChromeTheme) -> AnyElement {
    let inner = drawn(part, Some(look), ids, t);
    let key = ids.next("look");
    let selector = key.clone();
    let mut d = div().flex().flex_col().min_w(px(0.0));
    if let Some(w) = look.width {
        d = d.w(px(w)).flex_none();
    }
    if let Some(h) = look.height {
        d = d.h(px(h));
    }
    if look.grow {
        d = d.flex_1();
    }
    if look.scroll && look.height.is_none() {
        // A list needs a bounded height, and a mod's tab bounds none: unbounded, every row is drawn.
        d = d.h(px(300.0));
    }
    if let Some(p) = look.padding {
        d = d.p(px(p));
    }
    let background = look.background.map(|bg| colour_of(bg, t));
    if let Some(bg) = background.or(look.selected.then_some(t.bg_active)) {
        d = d.bg(hsla(bg)).rounded(manifold_ui::rpx(4.0));
    }
    // A text in its box takes the box's colour, so a hover look can change it.
    let text_colour = look.color.map(|c| colour_of(c, t)).or(match part {
        Node::Text { tone, .. } => Some(mod_canvas::tone(*tone, t)),
        _ => None,
    });
    if let Some(c) = text_colour {
        d = d.text_color(hsla(c));
    }
    if let Some(size) = look.font_size {
        d = d.text_size(px(size));
    }
    if let Some(w) = look.weight {
        d = d.font_weight(FontWeight(f32::from(w)));
    }
    if look.hover_only {
        d = d.opacity(0.0).group_hover(ROW_GROUP, |s| s.opacity(1.0));
    }
    let mut d = d.id(ElementId::Name(key.clone().into())).debug_selector(move || selector);
    if let Some(paint) = look.hover {
        let bg = paint.background.map(|c| hsla(colour_of(c, t)));
        let fg = paint.color.map(|c| hsla(colour_of(c, t)));
        // Manifold changes it under the pointer: no call into the mod.
        d = d.hover(move |s| {
            let s = if let Some(bg) = bg { s.bg(bg) } else { s };
            if let Some(fg) = fg { s.text_color(fg) } else { s }
        });
    }
    let clicks = look.clicks;
    let (mod_id, copy) = (ids.mod_id.clone(), ids.at.clone());
    let at = Rc::new(move |cx: &mut gpui::App, id: u32, p: gpui::Point<gpui::Pixels>| {
        let (x, y) = (f32::from(p.x).round(), f32::from(p.y).round());
        mods::click_at(cx, &mod_id, copy.as_ref(), id, json!({ "x": x, "y": y }));
    });
    if clicks.left.is_some() || clicks.double.is_some() {
        let at = at.clone();
        d = d.on_click(move |e: &gpui::ClickEvent, _, cx| {
            // The innermost part with a click takes it: a row's own click stays out.
            cx.stop_propagation();
            let double = e.click_count() >= 2;
            let id = if double { clicks.double.or(clicks.left) } else { clicks.left };
            if let Some(id) = id {
                at(cx, id, e.position());
            }
        });
    }
    for (button, id) in
        [(gpui::MouseButton::Right, clicks.right), (gpui::MouseButton::Middle, clicks.middle)]
    {
        if let Some(id) = id {
            let at = at.clone();
            d = d.on_mouse_down(button, move |e: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                at(cx, id, e.position);
            });
        }
    }
    match &look.tip {
        Some(tip) => {
            let tipped = ElementId::Name(format!("{key}-tip").into());
            Tip::new(tipped, tip.clone(), d.child(inner)).min_w(px(0.0)).into_any_element()
        }
        None => d.child(inner).into_any_element(),
    }
}

/// One part of a mod's view, with the look its box gives it.
fn drawn(node: &Node, look: Option<&Look>, ids: &mut Ids, t: &ChromeTheme) -> AnyElement {
    let colour = look.and_then(|l| l.color).map(|c| colour_of(c, t));
    match node {
        Node::Styled(part, look) => styled(part, look, ids, t),
        Node::Column(parts) => line(parts, false, look, ids, t),
        Node::Row(parts) => line(parts, true, look, ids, t),
        Node::Text { text, tone, bold } => {
            let key = ElementId::Name(ids.next("text").into());
            let text = cut_text(key, text.clone());
            // In a box of its own the box carries its colour (`styled`).
            let text = match look {
                Some(_) => text,
                None => text.text_color(hsla(mod_canvas::tone(*tone, t))),
            };
            let text = if *bold { text.font_weight(gpui::FontWeight::SEMIBOLD) } else { text };
            text.into_any_element()
        }
        Node::Icon { name, size } => {
            let Some(data) = mod_icon(name) else { return div().into_any_element() };
            let key = ids.next("icon");
            gpui::svg()
                .data(data)
                .flex_none()
                .size(px(*size))
                .text_color(hsla(colour.unwrap_or(t.text_dim)))
                .debug_selector(move || key)
                .into_any_element()
        }
        Node::Image { svg, .. } => {
            let Some(svg) = svg else { return div().into_any_element() };
            let key = ids.next("image");
            let (w, h) = (look.and_then(|l| l.width), look.and_then(|l| l.height));
            // shortcut: the image is made again each frame from its text (gpui keys its raster by
            // the bytes); keep it on the mod if a view with many images draws slowly.
            let image = gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.as_bytes().to_vec());
            gpui::img(std::sync::Arc::new(image))
                .flex_none()
                .w(px(w.unwrap_or(16.0)))
                .h(px(h.unwrap_or(16.0)))
                .debug_selector(move || key)
                .into_any_element()
        }
        Node::Badge(count) => {
            let text = if *count > 99 { "99+".to_owned() } else { count.to_string() };
            div()
                .flex_none()
                .px(px(5.0))
                .rounded_full()
                .bg(hsla(colour.unwrap_or(t.accent)))
                .text_color(hsla(t.accent_contrast))
                .text_size(px(10.0))
                .child(text)
                .into_any_element()
        }
        Node::Mark(state) => mark(state, MARK_SIZE, 0.0, t),
        Node::Button { label, click } => {
            let (mod_id, copy, click) = (ids.mod_id.clone(), ids.at.clone(), *click);
            let key = ElementId::Name(ids.next("button").into());
            Button::new(key, label.clone())
                .size(Size::Compact)
                .on_press(move |_: &Pressed, _, cx| {
                    // A button's press is its own: a clickable row around it stays out.
                    cx.stop_propagation();
                    mods::click(cx, &mod_id, copy.as_ref(), click);
                })
                .into_any_element()
        }
        Node::Progress(part) => progress(*part, t),
        Node::Divider => div().w_full().h(px(1.0)).bg(hsla(t.border_soft())).into_any_element(),
        Node::Canvas(c) => {
            let (mod_id, copy) = (ids.mod_id.clone(), ids.at.clone());
            mod_canvas::draw(c, ids.next("canvas"), mod_id, copy, &ids.pictures, t)
        }
        Node::Frames { frames, ms } => {
            let key = ids.moving();
            let (frames, t, key_f) = (frames.clone(), *t, key.clone());
            let ids = ids.within(&key);
            let kind = Kind::Frames { count: frames.len(), ms: *ms };
            let part = moving(key.clone(), kind, move |m| {
                let shown = frames.get(m.frame).unwrap_or(&frames[0]);
                // Each frame's parts apart: a moving part in one is not the next one's.
                let mut within = ids.within(&format!("{key_f}-f{}", m.frame));
                self::node(shown, &mut within, &t)
            });
            let id = ElementId::Name(key.clone().into());
            div()
                .id(id)
                .debug_selector(move || key.clone())
                .min_w(px(0.0))
                .child(part)
                .into_any_element()
        }
        Node::Moving(part, motion) => {
            let key = ids.moving();
            let mut within = ids.within(&key);
            let (part, mut motion, t) = ((**part).clone(), *motion, *t);
            // A turn no one sees needs no frames.
            if matches!(&part, Node::Mark(state) if !shape_of(state).turns()) {
                motion = Motion { spin_ms: None, ..motion };
            }
            // The look of the box around the motion reaches the part inside it.
            let look = look.cloned();
            // A scroll list needs the box's height through the motion's wrappers.
            let fills = look.as_ref().is_some_and(|l| l.scroll);
            let kind = Kind::Moving { motion, part: part.clone() };
            let id = ElementId::Name(key.clone().into());
            let selector = key.clone();
            let drawn = moving(key, kind, move |m| {
                let looped = motion.looping.zip(m.looped);
                let size = looped.filter(|(l, _)| l.property == Property::Size);
                let inner = match &part {
                    Node::Mark(state) => match size {
                        // The room of its largest size, so nothing beside it moves.
                        Some((l, v)) => div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(l.from.max(l.to)))
                            .child(mark(state, v, m.turn, &t))
                            .into_any_element(),
                        None => mark(state, MARK_SIZE, m.turn, &t),
                    },
                    Node::Progress(to) => {
                        let from = m.from_progress.unwrap_or(*to);
                        progress(from + (to - from) * m.change, &t)
                    }
                    other => drawn(other, look.as_ref(), &mut within, &t),
                };
                let mut wrap = div().relative().min_w(px(0.0));
                if fills {
                    wrap = wrap.flex().flex_col().size_full().min_h(px(0.0));
                }
                // A change fades in, but a progress, which slides to its new value instead.
                let mut opacity = if matches!(part, Node::Progress(_)) { 1.0 } else { m.change };
                match looped {
                    Some((l, v)) if l.property == Property::Opacity => opacity *= v,
                    Some((l, v)) if l.property == Property::X => wrap = wrap.left(px(v)),
                    Some((l, v)) if l.property == Property::Y => wrap = wrap.top(px(v)),
                    _ => {}
                }
                wrap.opacity(opacity).child(inner).into_any_element()
            });
            let wrap = div().id(id).debug_selector(move || selector.clone()).min_w(px(0.0));
            let wrap = if fills { wrap.flex().flex_col().flex_1().min_h(px(0.0)) } else { wrap };
            wrap.child(drawn).into_any_element()
        }
    }
}

/// A mark's own size, in px.
const MARK_SIZE: f32 = 10.0;

/// The shape of a state's mark.
fn shape_of(state: &str) -> MarkShape {
    super::pulse::mark_shape(Some(status_of(state)))
}

/// A state's mark, `size` px, turned by `turn` radians.
fn mark(state: &str, size: f32, turn: f32, t: &ChromeTheme) -> AnyElement {
    let status = status_of(state);
    let colour = t.state(match status {
        RowStatus::Pulse(s) => s.color(),
        RowStatus::Approval => manifold_pulse::APPROVAL_COLOR,
    });
    manifold_ui::mark_turned(shape_of(state), colour, t.bg, size, turn)
}

/// A bar filled to `part`.
fn progress(part: f32, t: &ChromeTheme) -> AnyElement {
    let filled = div().h_full().rounded_full().bg(hsla(t.accent));
    let filled = filled.w(gpui::relative(part.clamp(0.0, 1.0)));
    let bar = div().w_full().h(px(4.0)).rounded_full().bg(hsla(t.border_soft()));
    bar.child(filled).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::areas::tests::{at, draw, use_file, window};
    use super::super::side_panel::SideTab;
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use manifold_mods::runner::Out;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// A row with a text and a button that shows something else.
    const GO: &str = "manifold.show({ row: [{ text: 'tick' },
        { button: 'Go', onClick: () => manifold.show('clicked') }] });";

    /// The window with its panel on Files, and mod `clock` of `main` switched on.
    fn with_clock<'a>(
        cx: &'a mut TestAppContext,
        data: &std::path::Path,
        main: &str,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext, mpsc::Receiver<Out>) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        let said = cx.update(|_, cx| crate::mods::test_mod_on(cx, data, "clock", main));
        draw(cx);
        (view, cx, said)
    }

    /// The next view mod `clock` shows, taken in as the app takes it, waiting at most 20 seconds.
    fn next_view(said: &mpsc::Receiver<Out>, cx: &mut VisualTestContext) -> Node {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match said.recv_timeout(left).expect("the mod showed nothing within 20 seconds") {
                Out::Show(id, node) => {
                    cx.update(|_, cx| crate::mods::take_out(Out::Show(id, node.clone()), cx));
                    draw(cx);
                    return node;
                }
                out @ Out::Action(..) => cx.cx.update(|cx| crate::mods::take_out(out, cx)),
                _ => continue,
            }
        }
    }

    /// One mod on two panes (#1022) and in a tab: each view's parts move on their own (#1021).
    #[test]
    fn each_panes_copy_has_ids_of_its_own() {
        let ids = |pane: Option<u64>| {
            let mut ids = super::Ids::new("clock", pane.map(mods::CopyAt::Pane));
            let within = ids.within(&ids.moving());
            let reaches = match within.at {
                Some(mods::CopyAt::Pane(id)) => Some(id),
                _ => None,
            };
            assert_eq!(reaches, pane, "a button in a moving part still reaches its own copy");
            (ids.next("button"), ids.moving())
        };
        let (tab, one, two) = (ids(None), ids(Some(1)), ids(Some(2)));
        assert_ne!(one, two);
        assert_ne!(one.1, two.1);
        assert_ne!(tab.1, one.1);
    }

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><rect width="4" height="4" fill="red"/></svg>"#;

    /// Shows `json` as mod `clock`'s view in its tab, in front; images get [`SVG`].
    fn put(json: serde_json::Value, said: &mpsc::Receiver<Out>, cx: &mut VisualTestContext) {
        let end = Instant::now() + Duration::from_secs(20);
        let tag = loop {
            let left = end.saturating_duration_since(Instant::now());
            if let Out::Show(tag, _) = said.recv_timeout(left).expect("the mod showed nothing") {
                break tag;
            }
        };
        let mut node = manifold_mods::view::parse_view(&json).unwrap();
        manifold_mods::view::find_images(&mut node, &|_| Some(SVG.into())).unwrap();
        cx.update(|_, cx| crate::mods::take_out(Out::Show(tag, node), cx));
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
    }

    /// The tooltip that shows once the pointer rests on `selector`.
    fn tip_on(
        selector: &'static str,
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Option<String> {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        let on = gpui::point(bounds.left() + gpui::px(2.0), bounds.center().y);
        cx.simulate_mouse_move(on, None, Modifiers::none());
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay = Duration::from_millis(manifold_core::timers::TooltipClock::DELAY_MS + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        cx.update(|_, cx| overlay.read(cx).tip_text().map(|t| t.to_string()))
    }

    /// #1047: WHEN a mod shows an icon by name THEN it looks as Manifold's own icon
    /// of that name.
    #[test]
    fn every_icon_a_mod_names_is_manifolds_own() {
        for name in manifold_mods::view::ICONS {
            assert!(mod_icon(name).is_some(), "{name} draws nothing");
        }
        assert_eq!(mod_icon("branch"), Some(crate::icons::BRANCH));
        assert_eq!(mod_icon("panel-left"), Some(crate::icons::PANEL_LEFT));
    }

    /// #1047: WHEN a mod colours a part by a theme role and the user switches the
    /// theme THEN the part takes the new theme's colour.
    #[test]
    fn a_role_is_read_from_the_theme_in_use() {
        let (a, b) = (ChromeTheme::GRAPHITE, ChromeTheme::LIGHT);
        for (role, of) in [
            (Role::Accent, (a.accent, b.accent)),
            (Role::Raised, (a.bg_elev, b.bg_elev)),
            (Role::Dim, (a.text_dim, b.text_dim)),
        ] {
            assert_eq!((colour_of(Colour::Role(role), &a), colour_of(Colour::Role(role), &b)), of);
            assert_ne!(of.0, of.1, "{role:?} is the same in both themes");
        }
        let own = Colour::Rgb(0x123456);
        assert_eq!(colour_of(own, &a), colour_of(own, &b));
    }

    /// #1047: WHEN a mod sets widths, padding and gaps THEN the parts sit as set;
    /// WHEN a mod shows an image from its folder THEN it is drawn at the size given.
    #[gpui::test]
    fn sizes_padding_gaps_and_images_sit_as_set(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        let json = serde_json::json!({ "column": [
            { "row": [{ "text": "a", "width": 50 }, { "text": "b", "width": 70, "padding": 6 }],
              "gap": 10 },
            { "image": "logo.svg", "width": 24, "height": 20 },
        ]});
        put(json, &said, cx);
        fn b(s: &'static str, cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
            cx.debug_bounds(s).unwrap_or_else(|| panic!("{s}"))
        }
        let (a, bb) = (b("mod-clock-look-2", cx), b("mod-clock-look-4", cx));
        assert_eq!((a.size.width, bb.size.width), (gpui::px(50.0), gpui::px(70.0)));
        assert_eq!(bb.left() - a.right(), gpui::px(10.0), "the gap");
        // The same line of text, 6 px of padding above and below it.
        assert_eq!(bb.size.height - a.size.height, gpui::px(12.0), "the padding");
        let image = b("mod-clock-image-6", cx);
        assert_eq!((image.size.width, image.size.height), (gpui::px(24.0), gpui::px(20.0)));
    }

    /// #1047: WHEN a mod gives a part a tip THEN Manifold's tooltip shows on hover.
    #[gpui::test]
    fn a_tip_shows_on_hover(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, said) = with_clock(cx, tmp.path(), GO);
        put(serde_json::json!({ "icon": "lock", "tip": "Signed in" }), &said, cx);
        assert_eq!(tip_on("mod-clock-look-2", &view, cx).as_deref(), Some("Signed in"));
    }

    /// #1047: WHEN a mod's text does not fit THEN it ends in "…" and shows whole on
    /// hover.
    #[gpui::test]
    fn a_text_that_does_not_fit_shows_whole_on_hover(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, said) = with_clock(cx, tmp.path(), GO);
        let long = "a name far too long for sixty pixels";
        put(serde_json::json!({ "text": long, "width": 60 }), &said, cx);
        assert!(cx.debug_bounds("mod-clock-look-2").unwrap().size.width <= gpui::px(60.0));
        assert_eq!(tip_on("mod-clock-look-2", &view, cx).as_deref(), Some(long));
    }

    /// Mod `clock`'s tab, brought in front once the mod showed its first view.
    fn open_tab(said: &mpsc::Receiver<Out>, cx: &mut VisualTestContext) {
        next_view(said, cx);
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
    }

    /// The first text in `node`, through its rows, looks and motion.
    fn first_text(node: &Node) -> String {
        match node {
            Node::Text { text, .. } => text.clone(),
            Node::Row(parts) | Node::Column(parts) => first_text(&parts[0]),
            Node::Styled(part, _) | Node::Moving(part, _) => first_text(part),
            other => panic!("{other:?}"),
        }
    }

    /// The text the mod shows after the `what` click, failing with that click's name.
    fn heard(what: &str, said: &mpsc::Receiver<Out>, cx: &mut VisualTestContext) -> String {
        let shown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| next_view(said, cx)));
        first_text(&shown.unwrap_or_else(|_| panic!("the {what} click reached no function")))
    }

    /// #1048: WHEN the user right-clicks, double-clicks or middle-clicks a part
    /// THEN the mod's function for that click runs with the position.
    #[gpui::test]
    fn every_click_on_a_part_reaches_its_function_with_the_position(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        // Every click shows the part again, its text saying which click and where.
        let main = "const said = (w) => (p) => view(w + ' ' + p.x + ' ' + p.y);
            const view = (text) => manifold.show({ row: [{ text, width: 100, height: 20,
                onRightClick: said('right'), onDoubleClick: said('double'),
                onMiddleClick: said('middle') }] });
            view('hit');";
        let (_view, cx, said) = with_clock(cx, tmp.path(), main);
        open_tab(&said, cx);
        let hit = cx.debug_bounds("mod-clock-look-2").expect("the part");
        let p = hit.center();
        let (x, y) = (f32::from(p.x).round(), f32::from(p.y).round());
        let none = Modifiers::none();
        cx.simulate_mouse_down(p, gpui::MouseButton::Right, none);
        cx.simulate_mouse_up(p, gpui::MouseButton::Right, none);
        assert_eq!(heard("right", &said, cx), format!("right {x} {y}"));
        cx.simulate_mouse_down(p, gpui::MouseButton::Middle, none);
        cx.simulate_mouse_up(p, gpui::MouseButton::Middle, none);
        assert_eq!(heard("middle", &said, cx), format!("middle {x} {y}"));
        let button = gpui::MouseButton::Left;
        cx.simulate_event(gpui::MouseDownEvent {
            position: p,
            modifiers: none,
            button,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: p,
            modifiers: none,
            button,
            click_count: 2,
        });
        assert_eq!(heard("double", &said, cx), format!("double {x} {y}"));
    }

    /// #1048: WHEN the pointer moves over a row with a hover look THEN the row
    /// shows it at once, without the mod's script running; WHEN the pointer is on a row THEN its
    /// hover-only buttons show, and nothing else in the row moves. (The colours and the button
    /// coming into sight: `smoke`.)
    #[gpui::test]
    fn hover_is_manifolds_alone_and_moves_nothing(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        put(
            serde_json::json!({ "row": [
                { "text": "name", "grow": true },
                { "icon": "close", "hoverOnly": true, "onClick": 7 },
            ], "hover": { "background": "raised" }, "selected": true }),
            &said,
            cx,
        );
        // Ids: name's text 1 and box 2, the icon 3 and its box 4, the row's box 5.
        let before: Vec<_> = ["mod-clock-look-2", "mod-clock-look-4", "mod-clock-look-5"]
            .map(|s| cx.debug_bounds(s).unwrap_or_else(|| panic!("{s}")))
            .into();
        assert!(before[1].size.width > gpui::px(0.0), "the hover-only part keeps its room");
        cx.simulate_mouse_move(before[0].center(), None, Modifiers::none());
        draw(cx);
        let after: Vec<_> = ["mod-clock-look-2", "mod-clock-look-4", "mod-clock-look-5"]
            .map(|s| cx.debug_bounds(s).unwrap())
            .into();
        assert_eq!(before, after, "something moved under the pointer");
        assert!(said.try_recv().is_err(), "the mod heard of the hover");
    }

    /// #1048: WHEN a mod shows 5000 rows in a scroll part THEN it scrolls smoothly
    /// and only the rows on screen are drawn. (Smoothly: `smoke`.)
    #[gpui::test]
    fn a_long_list_draws_only_the_rows_on_screen(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        let rows: Vec<_> = (0..5000)
            .map(|i| serde_json::json!({ "text": format!("row {i}"), "height": 20 }))
            .collect();
        put(serde_json::json!({ "column": rows, "scroll": true, "height": 300 }), &said, cx);
        let row = |ix: usize| -> &'static str {
            Box::leak(format!("mod-clock-list-1-r{ix}-look-2").into_boxed_str())
        };
        assert!(cx.debug_bounds(row(0)).is_some(), "the first row is drawn");
        let drawn = (0..5000).filter(|ix| cx.debug_bounds(row(*ix)).is_some()).count();
        assert!(drawn <= 20, "{drawn} rows drawn for 300 px");
        let list = cx.debug_bounds("mod-clock-list-1").expect("the list");
        for _ in 0..10 {
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: list.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-200.0))),
                ..Default::default()
            });
            cx.run_until_parked();
            draw(cx);
        }
        assert!(cx.debug_bounds(row(0)).is_none(), "the first row is still drawn");
        assert!(cx.debug_bounds(row(100)).is_some(), "row 100 is not drawn after 2000 px");
    }

    /// A list with no `height` is 300 px high: nothing else bounds it in a tab.
    #[gpui::test]
    fn a_list_with_no_height_still_draws_only_the_rows_on_screen(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        let rows: Vec<_> = (0..5000)
            .map(|i| serde_json::json!({ "text": format!("row {i}"), "height": 20 }))
            .collect();
        put(serde_json::json!({ "column": rows, "scroll": true }), &said, cx);
        let row = |ix: usize| -> &'static str {
            Box::leak(format!("mod-clock-list-1-r{ix}-look-2").into_boxed_str())
        };
        assert!(cx.debug_bounds(row(0)).is_some(), "the first row is drawn");
        let drawn = (0..5000).filter(|ix| cx.debug_bounds(row(*ix)).is_some()).count();
        assert!(drawn <= 20, "{drawn} rows drawn with no height");
    }

    /// A list with motion on it is still a list: its look reaches the part inside the motion.
    #[gpui::test]
    fn a_moving_list_still_draws_only_the_rows_on_screen(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        let rows: Vec<_> = (0..5000)
            .map(|i| serde_json::json!({ "text": format!("row {i}"), "height": 20 }))
            .collect();
        let list =
            serde_json::json!({ "column": rows, "scroll": true, "height": 300, "transition": 200 });
        put(list, &said, cx);
        let row = |ix: usize| -> &'static str {
            Box::leak(format!("mod-clock-move-list-1-r{ix}-look-2").into_boxed_str())
        };
        assert!(cx.debug_bounds(row(0)).is_some(), "the list is not drawn as a list");
        let drawn = (0..5000).filter(|ix| cx.debug_bounds(row(*ix)).is_some()).count();
        assert!(drawn <= 20, "{drawn} rows drawn for 300 px");
    }

    /// A click on a button inside a clickable row reaches the button's function only.
    #[gpui::test]
    fn a_click_inside_a_clickable_row_reaches_only_the_innermost(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        // Every click shows the row again, its first text saying who heard it.
        let main = "const row = (said) => manifold.show({ row: [{ text: said, width: 80 },
            { button: 'Close', onClick: () => row('button') }], onClick: () => row('row') });
            row('name');";
        let (_view, cx, said) = with_clock(cx, tmp.path(), main);
        open_tab(&said, cx);
        // Ids: the name's text 1 and box 2, the button 3, the row's box 4.
        let button = at("button:mod-clock-button-3", cx).center();
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(first_text(&next_view(&said, cx)), "button");
        cx.run_until_parked();
        assert!(said.recv_timeout(Duration::from_millis(300)).is_err(), "the row heard it too");
        let row = cx.debug_bounds("mod-clock-look-4").expect("the row");
        cx.simulate_click(
            gpui::point(row.left() + gpui::px(10.0), row.center().y),
            Modifiers::none(),
        );
        assert_eq!(first_text(&next_view(&said, cx)), "row");
    }

    #[gpui::test]
    fn a_mod_that_is_on_has_a_tab_after_files(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = with_clock(cx, tmp.path(), GO);
        let (files, clock) = (at("side-tab-files", cx), at("side-tab-mod-clock", cx));
        assert!(clock.left() >= files.right() - gpui::px(1.0), "{files:?} {clock:?}");
        assert!(cx.debug_bounds("mod-tab-clock").is_none(), "Files stays in front");
    }

    /// #1198: WHEN the layout in use places a mod THEN it has no tab in the right panel
    /// and no row in its menu; WHEN a layout without it comes into use THEN its tab is there again.
    #[gpui::test]
    fn a_mod_the_layout_places_has_no_tab(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_clock(cx, tmp.path(), GO);
        // In front, as after a click on its tab.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.mod_tab = Some("clock".into())));
        let right = r#"{"id":"right","tabs":["memory","files"]}"#;
        let rows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.mod_menu(cx))).len()
        };
        for panes in [
            r#"{"block":"panes","frame":{"lone":true,"header":{"mod":"clock","show":"always"}}}"#,
            r#"{"block":"panes","float":[{"block":"mod:clock","edge":"top"}]}"#,
        ] {
            use_file(&view, &format!(r#"{{"body":{{"row":[{panes},{right}]}}}}"#), cx);
            assert!(cx.debug_bounds("side-tab-files").is_some(), "no panel: {panes}");
            assert!(cx.debug_bounds("side-tab-mod-clock").is_none(), "a tab too: {panes}");
            assert_eq!(rows(cx), 0, "{panes}");
        }
        use_file(&view, &format!(r#"{{"body":{{"row":["panes",{right}]}}}}"#), cx);
        assert!(cx.debug_bounds("side-tab-mod-clock").is_some(), "its tab did not come back");
        assert_eq!(rows(cx), 1);
    }

    #[gpui::test]
    fn its_tab_draws_its_view_and_a_click_reaches_the_mod(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, said) = with_clock(cx, tmp.path(), GO);
        let first = next_view(&said, cx);
        assert!(matches!(first, Node::Row(_)), "{first:?}");
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("mod-tab-clock").is_some(), "its tab is not in front");
        let saved = cx.update(|_, cx| view.read(cx).side.ui()[2].1.clone());
        assert_eq!(saved, "mod:clock");
        let point = at("button:mod-clock-button-2", cx).center();
        cx.simulate_click(point, Modifiers::none());
        let clicked = next_view(&said, cx);
        let Node::Text { text, .. } = clicked else { panic!("{clicked:?}") };
        assert_eq!(text, "clicked");
    }

    /// #1049: WHEN a mod's newest save does not load THEN its last good version keeps
    /// showing, with one line over it that says what is wrong.
    #[gpui::test]
    fn a_broken_save_keeps_the_view_with_a_line_over_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        next_view(&said, cx);
        let tab = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(tab, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("mod-kept-clock").is_none(), "a line while all is well");
        let main = tmp.path().join(crate::mods::FOLDER).join("clock").join("main.js");
        std::fs::write(main, "throw new Error('broken');").unwrap();
        cx.update(|_, cx| crate::mods::test_look(cx));
        draw(cx);
        assert!(cx.debug_bounds("mod-kept-clock").is_some(), "no line over the kept view");
        assert!(cx.debug_bounds("button:mod-clock-button-2").is_some(), "the kept view is gone");
    }

    /// #1053: WHEN a mod runs an action by its name THEN Manifold does what that action's key
    /// does; WHEN an action needs the user's yes THEN it still asks: Close pane's first press only
    /// arms it, as the key's does.
    #[gpui::test]
    fn a_mod_runs_an_action_as_its_key_would(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ row: [
            { button: 'Split', onClick: () => manifold.act('split-row') },
            { button: 'Close', onClick: () => manifold.act('close-pane') }] });";
        let (view, cx) = super::super::pulse::tests::setup(cx, 1);
        let said = cx.update(|_, cx| crate::mods::test_mod_on(cx, tmp.path(), "clock", main));
        let panes = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                ws.panes_in_tab(ws.tabs.active_index()).len()
            })
        };
        let before = panes(cx);
        let Node::Row(parts) = next_view(&said, cx) else { panic!("no row") };
        let clicks: Vec<u32> = parts
            .iter()
            .filter_map(|p| match p {
                Node::Button { click, .. } => Some(*click),
                _ => None,
            })
            .collect();
        let press = |click: u32, cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::mods::click(cx, "clock", None, click));
            let end = Instant::now() + Duration::from_secs(20);
            let out = loop {
                let left = end.saturating_duration_since(Instant::now());
                match said.recv_timeout(left).expect("no act within 20 seconds") {
                    out @ Out::Action(..) => break out,
                    _ => continue,
                }
            };
            // As the app takes it: outside any window's update, which `act` itself makes.
            cx.cx.update(|cx| crate::mods::take_out(out, cx));
            cx.run_until_parked();
        };
        press(clicks[1], cx);
        assert_eq!(panes(cx), before, "one press closed the pane");
        assert!(cx.update(|_, cx| view.read(cx).close_arm.pane.is_some()), "nothing armed");
        press(clicks[0], cx);
        assert_eq!(panes(cx), before + 1, "split-row split the pane");
        // Someone else's mod runs none of Manifold's actions (#1027), not even on a click.
        cx.update(|_, cx| {
            let from = serde_json::json!({ "clock": "gallery" });
            crate::config::set_setting(cx, crate::mods::FROM_SETTING, from);
        });
        press(clicks[0], cx);
        assert_eq!(panes(cx), before + 1, "a mod from the gallery split the pane");
    }

    /// #1053: WHEN the user changes a shortcut THEN the list a running mod reads says the new one.
    #[gpui::test]
    fn a_changed_shortcut_reaches_a_running_mod(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const now = () => manifold.show(String(
            manifold.actions().find((a) => a.name === 'split-row').shortcut));
            now();
            manifold.every(1, now);";
        let (_view, cx, said) = with_clock(cx, tmp.path(), main);
        let Node::Text { text: first, .. } = next_view(&said, cx) else { panic!("no text") };
        assert_ne!(first, "Ctrl+Alt+P");
        cx.cx.update(|cx| {
            cx.update_global::<crate::config::AppConfig, _>(|c, _| {
                let keys = serde_json::json!({ "keybindings": { "split-row": "Ctrl+Alt+P" } });
                c.0.config.insert("settings".into(), keys);
            });
            crate::bind_all_keys(cx);
        });
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "the mod never read the new chord");
            if let Node::Text { text, .. } = next_view(&said, cx)
                && text == "Ctrl+Alt+P"
            {
                break;
            }
        }
    }

    #[gpui::test]
    fn switching_it_off_removes_its_tab(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = with_clock(cx, tmp.path(), GO);
        next_view(&said, cx);
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
        cx.update(|_, cx| crate::mods::switch(cx, "clock", false)).unwrap();
        draw(cx);
        assert!(cx.debug_bounds("side-tab-mod-clock").is_none());
        assert!(cx.debug_bounds("mod-tab-clock").is_none());
    }

    /// #1176: WHEN more mods are on than fit as tabs THEN every one can still be
    /// reached (the "more" menu), none disappears; the one shown has its tab in the bar.
    #[gpui::test]
    fn many_mods_are_reached_through_the_more_menu(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        let ids: Vec<String> = (0..13).map(|i| format!("m{i:02}")).collect();
        let manifests: Vec<String> =
            ids.iter().map(|id| format!(r#"{{ "name": "Mod {id}" }}"#)).collect();
        let mods: Vec<(&str, &str, &str)> =
            ids.iter().zip(&manifests).map(|(id, m)| (id.as_str(), m.as_str(), TICK)).collect();
        let _said = cx.update(|_, cx| {
            let said = crate::mods::test_mods(cx, tmp.path(), &mods);
            for id in &ids {
                crate::mods::switch(cx, id, true).unwrap();
            }
            said
        });
        draw(cx);
        let (files, more) = (at("side-tab-files", cx), at("side-tab-mods-more", cx));
        assert!(more.left() >= files.right() - gpui::px(1.0), "{files:?} {more:?}");
        assert!(files.size.width > gpui::px(24.0), "Files is squeezed: {files:?}");
        assert!(cx.debug_bounds("side-tab-mod-m00").is_none(), "13 tabs in the bar");
        let menu = cx.update(|_, cx| view.update(cx, |ws, cx| ws.mod_menu(cx)));
        assert_eq!(menu.len(), 13, "a mod is not in the menu");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.mod_tab = Some("m07".into())));
        draw(cx);
        assert!(cx.debug_bounds("side-tab-mod-m07").is_some(), "the shown mod has no tab");
        assert!(cx.debug_bounds("mod-tab-m07").is_some(), "the picked mod does not show");
        assert!(cx.debug_bounds("side-tab-mods-more").is_some());
    }

    #[gpui::test]
    fn a_saved_mod_tab_that_is_gone_falls_back_to_files(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| {
            let mut ui = serde_json::Map::new();
            ui.insert("sidePanelTab".into(), "mod:gone".into());
            ui.insert("knowledgePanelVisible".into(), true.into());
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("ui".into(), ui.into());
                c
            });
            let panel = super::super::side_panel::SidePanel::load(cx);
            view.update(cx, |ws, _| ws.side = panel);
        });
        draw(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).side.mod_tab.clone()).as_deref(), Some("gone"));
        assert!(cx.update(|_, cx| view.read(cx).side.shows(SideTab::Files)), "Files is not shown");
        // Kept as it was: the mod may come back.
        let saved = cx.update(|_, cx| view.read(cx).side.ui()[2].1.clone());
        assert_eq!(saved, "mod:gone");
    }

    const CI: &str = r#"{ "name": "CI", "needs": { "network": ["api.github.com"] } }"#;
    const TICK: &str = "manifold.show('tick');";

    /// The window, in front, with `mods` read, each installed from a link: each waits for its
    /// notice.
    fn with_mods<'a>(
        cx: &'a mut TestAppContext,
        data: &std::path::Path,
        mods: &[(&str, &str, &str)],
    ) -> (Entity<Workspace>, &'a mut VisualTestContext, mpsc::Receiver<Out>) {
        let (view, cx) = window(cx);
        cx.update(|window, _| window.activate_window());
        let said = cx.update(|_, cx| crate::mods::test_mods_from(cx, data, mods, "link"));
        draw(cx);
        draw(cx);
        (view, cx, said)
    }

    /// A press on `selector` right away.
    fn press(selector: &str, cx: &mut VisualTestContext) {
        draw(cx);
        // gpui's selectors are 'static; a few leaked bytes per test click.
        let at = cx.debug_bounds(selector.to_owned().leak()).expect("the button is drawn");
        cx.simulate_click(at.center(), Modifiers::none());
        draw(cx);
    }

    /// A click on `selector` once the card has been up long enough to take one.
    fn click(selector: &str, cx: &mut VisualTestContext) {
        draw(cx);
        std::thread::sleep(ASK_GUARD);
        press(selector, cx);
    }

    fn rights(id: &str, cx: &mut VisualTestContext) -> Option<manifold_mods::rights::Rights> {
        cx.update(|_, cx| crate::mods::test_rights(cx, id))
    }

    fn look(cx: &mut VisualTestContext) {
        cx.update(|_, cx| crate::mods::test_look(cx));
        draw(cx);
    }

    fn card_drawn(id: &str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(format!("mod-ask-card-{id}").leak()).is_some()
    }

    #[gpui::test]
    fn turn_on_allows_and_opens_its_tab(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        assert!(card_drawn("ci", cx));
        assert_eq!(rights("ci", cx), None, "nothing runs before the yes");
        click("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), Some(manifold_mods::rights::Rights::All));
        assert!(!card_drawn("ci", cx));
        let tab = cx.update(|_, cx| view.read(cx).side.mod_tab.clone());
        assert_eq!(tab.as_deref(), Some("ci"));
        assert!(cx.debug_bounds("mod-tab-ci").is_some(), "its tab is not in front");
    }

    /// #1198: turned on, a mod the layout places shows there; the side panel stays as it is.
    #[gpui::test]
    fn turn_on_opens_no_tab_for_a_mod_the_layout_places(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        use_file(&view, r#"{"body":{"row":["panes","mod:ci"]}}"#, cx);
        click("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), Some(manifold_mods::rights::Rights::All));
        assert_eq!(cx.update(|_, cx| view.read(cx).side.mod_tab.clone()), None);
    }

    /// Files opened as a pane, as the picker opens it (#940).
    fn open_files_pane(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let open = super::super::block_pane::OpenBlockPane { block: "files".into() };
        view.update_in(cx, |ws, window, cx| ws.open_block_pane_action(&open, window, cx));
        draw(cx);
    }

    /// #940: while a pane shows Files, a mod that is on keeps its tab in Files' place.
    #[gpui::test]
    fn a_mods_tab_stays_while_a_pane_shows_files(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_clock(cx, tmp.path(), GO);
        open_files_pane(&view, cx);
        assert!(cx.debug_bounds("side-tab-files").is_none(), "Files is in the panel too");
        assert!(cx.debug_bounds("side-tab-mod-clock").is_some(), "the mod's tab is gone");
    }

    /// #940: a mod turned on while a pane shows Files opens its tab in Files' place.
    #[gpui::test]
    fn turn_on_opens_its_tab_while_a_pane_shows_files(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        open_files_pane(&view, cx);
        click("mod-ask-ci-Turn on", cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).side.mod_tab.clone()).as_deref(), Some("ci"));
        assert!(cx.debug_bounds("mod-tab-ci").is_some(), "its tab is not in front");
    }

    #[gpui::test]
    fn no_keeps_it_off_and_the_card_does_not_come_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        click("mod-ask-ci-No", cx);
        assert_eq!(rights("ci", cx), None);
        assert!(!card_drawn("ci", cx));
        std::fs::write(tmp.path().join("mods/ci/main.js"), "manifold.show('new');").unwrap();
        look(cx);
        assert!(!card_drawn("ci", cx), "the card came again");
        assert_eq!(rights("ci", cx), None);
    }

    /// #1020: someone else's mod shows its notice again for a new version, and runs with every
    /// right once turned on.
    #[gpui::test]
    fn a_new_version_shows_its_notice_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        click("mod-ask-ci-Turn on", cx);
        assert!(!card_drawn("ci", cx));
        std::fs::write(tmp.path().join("mods/ci/main.js"), "manifold.show('two');").unwrap();
        look(cx);
        assert!(card_drawn("ci", cx), "a new version did not show its notice");
        assert_eq!(rights("ci", cx), None, "a new version ran before its notice");
        click("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), Some(manifold_mods::rights::Rights::All));
    }

    /// After No, the switch in Settings brings the notice back: it is not seen yet.
    #[gpui::test]
    fn on_in_settings_after_no_shows_the_notice(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        click("mod-ask-ci-No", cx);
        assert!(!card_drawn("ci", cx));
        cx.update(|_, cx| mods::switch(cx, "ci", true)).unwrap();
        look(cx);
        assert!(card_drawn("ci", cx), "its notice did not come");
        assert_eq!(rights("ci", cx), None);
    }

    #[gpui::test]
    fn a_newer_save_replaces_the_open_cards_lines(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        let lines = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.read(cx).mod_asks.iter().map(|a| a.card.lines.clone()).collect::<Vec<_>>()
            })
        };
        assert_eq!(lines(cx), [vec!["Reaches the network".to_owned()]]);
        draw(cx);
        std::thread::sleep(ASK_GUARD);
        std::fs::write(tmp.path().join("mods/ci/main.js"), "manifold.run('gh', []);").unwrap();
        look(cx);
        assert_eq!(lines(cx), [vec!["Reaches the network".to_owned(), "Runs programs".to_owned()]]);
        // The new text waits again: a press at once was meant for the card as it was.
        press("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), None);
        click("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), Some(manifold_mods::rights::Rights::All));
    }

    /// An agent's new card lies over the mods' cards in the stack: theirs moved under the
    /// pointer, and a press at once was meant for what was there.
    #[gpui::test]
    fn a_new_agent_card_makes_a_mods_card_wait_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        draw(cx);
        std::thread::sleep(ASK_GUARD);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.test_agent_card(1, cx)));
        press("mod-ask-ci-Turn on", cx);
        assert_eq!(rights("ci", cx), None, "a press meant for what was there counted");
        click("mod-ask-ci-Turn on", cx);
        assert!(rights("ci", cx).is_some(), "the card took no yes once it waited");
    }

    /// #1020: Duplicate in Ctrl+K and the agents' `duplicate` tool, which asks nobody, copy a mod
    /// with where it came from: both copies wait for their notice.
    #[gpui::test]
    fn each_way_to_duplicate_keeps_the_origin(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|_, cx| {
            cx.set_global(crate::config::AppConfig(crate::config::load_isolated(tmp.path())))
        });
        let mods = [("ci", CI, TICK)];
        let _said = cx.update(|_, cx| crate::mods::test_mods_from(cx, tmp.path(), &mods, "link"));
        let action = super::super::layouts::Duplicate { mod_id: "ci".into() };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.duplicate(&action, window, cx)));
        let what = manifold_core::agent_tools::Duplicate::Mod("ci".into());
        let said = cx.update(|_, cx| super::super::agent_asks::duplicate_tool(&what, cx));
        assert!(!said.is_error, "{said:?}");
        look(cx);
        for id in ["ci-copy", "ci-copy-2"] {
            assert!(tmp.path().join("mods").join(id).is_dir(), "{id} was not made");
            assert_eq!(rights(id, cx), None, "{id} runs before its notice");
            assert!(card_drawn(id, cx), "{id} shows no notice");
        }
    }

    /// #680: a yes counts only once all of the card's text was on screen.
    #[gpui::test]
    fn a_yes_before_the_text_was_seen_does_not_count(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = with_mods(cx, tmp.path(), &[("ci", CI, TICK)]);
        let press_now = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.mod_asks[0].shown = Instant::now() - 2 * ASK_GUARD;
                    ws.press_mod("ci", true, window, cx)
                })
            })
        };
        cx.update(|_, cx| view.update(cx, |ws, _| ws.mod_asks[0].seen = Rc::default()));
        press_now(cx);
        assert_eq!(rights("ci", cx), None, "a yes before the text was seen counted");
        draw(cx);
        press_now(cx);
        assert!(rights("ci", cx).is_some(), "the yes after it was seen did not count");
    }

    /// #1020: the user's own mod never shows a card.
    #[gpui::test]
    fn the_users_own_mod_shows_no_card(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|window, _| window.activate_window());
        let mods = [("ci", CI, TICK)];
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &mods));
        draw(cx);
        assert!(!card_drawn("ci", cx));
        assert!(cx.update(|_, cx| view.read(cx).mod_asks.is_empty()));
        assert_eq!(rights("ci", cx), Some(manifold_mods::rights::Rights::All));
    }

    /// A mod whose tab shows a dot that moves 40 px to the right and back each second, and text
    /// that runs through three frames of half a second; once, with no timer.
    const MOVES: &str = "manifold.show({ column: [
        { frames: ['one', 'two', 'three'], ms: 500 },
        { mark: 'done', loop: { property: 'x', from: 0, to: 40, period: 1000 } },
        { mark: 'working', spin: 800 },
        'still',
    ] });";

    /// The mod of `main` with its tab in front of a window in front, its first view drawn.
    fn moving_tab<'a>(
        cx: &'a mut TestAppContext,
        data: &std::path::Path,
        main: &str,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext, mpsc::Receiver<Out>) {
        let (view, cx, said) = with_clock(cx, data, main);
        cx.update(|window, _| window.activate_window());
        next_view(&said, cx);
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
        (view, cx, said)
    }

    /// `ms` later, drawn in steps of 100 ms, as the frame clock would.
    fn later(ms: u64, cx: &mut VisualTestContext) {
        later_by(ms, 100, cx);
    }

    fn later_by(ms: u64, step: u64, cx: &mut VisualTestContext) {
        for _ in 0..ms / step {
            cx.executor().advance_clock(Duration::from_millis(step));
            draw(cx);
        }
    }

    fn shown(key: &str, cx: &mut VisualTestContext) -> (f64, super::super::mod_motion::Moment) {
        cx.update(|_, cx| super::super::mod_motion::shown(cx, key)).expect("the part is drawn")
    }

    /// The mod said nothing more: its script did not run.
    fn quiet(said: &mpsc::Receiver<Out>) {
        let more: Vec<_> = said.try_iter().filter(|o| matches!(o, Out::Show(..))).collect();
        assert!(more.is_empty(), "the mod ran again: {more:?}");
    }

    /// A canvas 100 by 50: a floor, a lamp that pulses, a desk on the right half's top.
    const ROOM: &str = "manifold.show({ canvas: [
        { rect: [0, 0, 100, 50], fill: 'faint', id: 'floor' },
        { circle: [20, 20, 5], id: 'lamp',
          loop: { property: 'opacity', from: 0.2, to: 1, period: 1000 } },
        { rect: [50, 0, 50, 25], fill: 'accent', id: 'desk' },
    ], width: 100, height: 50, zoom: true,
       onClick: (e) => manifold.show(e.id + ' ' + e.x + ' ' + e.y) });";

    const CANVAS: &str = "mod-clock-canvas-1";
    const DESK: &str = "mod-clock-canvas-1-s2-at";

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1.5
    }

    /// #1056: WHEN a mod draws shapes at positions on a canvas THEN they show there, scaled with
    /// the canvas, which keeps its proportions.
    #[gpui::test]
    fn shapes_show_at_their_places_scaled_with_the_canvas(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), ROOM);
        let (canvas, desk) = (at(CANVAS, cx), at(DESK, cx));
        let (w, h) = (f32::from(canvas.size.width), f32::from(canvas.size.height));
        assert!(w > 100.0 && near(h, w / 2.0), "{canvas:?}");
        assert!(near(f32::from(desk.left() - canvas.left()), w / 2.0), "{desk:?} in {canvas:?}");
        assert!(near(f32::from(desk.top() - canvas.top()), 0.0), "{desk:?} in {canvas:?}");
        assert!(near(f32::from(desk.size.width), w / 2.0), "{desk:?}");
        assert!(near(f32::from(desk.size.height), h / 2.0), "{desk:?}");
    }

    /// #1056: WHEN a shape has native motion THEN it moves while the mod's script does not run.
    #[gpui::test]
    fn a_shape_moves_without_the_script(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = moving_tab(cx, tmp.path(), ROOM);
        let lamp = "mod-clock-canvas-1-s1";
        let first = shown(lamp, cx).1.looped.unwrap();
        later(300, cx);
        let then = shown(lamp, cx).1.looped.unwrap();
        assert!(then > first, "{first} -> {then}");
        quiet(&said);
    }

    /// #1056: WHEN the user clicks a shape THEN the mod gets its id and the position.
    #[gpui::test]
    fn a_click_on_a_shape_tells_the_mod_its_id_and_where(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = moving_tab(cx, tmp.path(), ROOM);
        let desk = at(DESK, cx).center();
        cx.simulate_click(desk, Modifiers::none());
        let Node::Text { text, .. } = next_view(&said, cx) else { panic!("no text") };
        let words: Vec<&str> = text.split(' ').collect();
        assert_eq!(words[0], "desk", "{text}");
        let (x, y): (f32, f32) = (words[1].parse().unwrap(), words[2].parse().unwrap());
        assert!(near(x, 75.0) && near(y, 12.5), "{text}");
    }

    /// #1056: WHEN a canvas allows zoom and pan THEN the wheel zooms and a drag pans without
    /// the script running; a drag is no click.
    #[gpui::test]
    fn the_wheel_zooms_and_a_drag_pans_without_the_script(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = moving_tab(cx, tmp.path(), ROOM);
        let before = at(DESK, cx);
        let wheel = gpui::ScrollWheelEvent {
            position: at(CANVAS, cx).center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
            ..Default::default()
        };
        // Twice: room enough to pan both ways.
        cx.simulate_event(wheel.clone());
        cx.simulate_event(wheel);
        draw(cx);
        let zoomed = at(DESK, cx);
        assert!(zoomed.size.width > before.size.width + px(10.0), "{before:?} -> {zoomed:?}");
        let from = at(CANVAS, cx).center();
        let to = gpui::point(from.x - px(30.0), from.y);
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::none());
        draw(cx);
        let panned = at(DESK, cx);
        assert!(near(f32::from(zoomed.left() - panned.left()), 30.0), "{zoomed:?} -> {panned:?}");
        quiet(&said);
    }

    #[gpui::test]
    fn frames_show_in_turn_without_the_script(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = moving_tab(cx, tmp.path(), MOVES);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 0);
        later(500, cx);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 1);
        later(500, cx);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 2);
        later(500, cx);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 0, "and round again");
        quiet(&said);
    }

    #[gpui::test]
    fn a_loop_and_a_spin_move_smoothly_without_the_script(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, said) = moving_tab(cx, tmp.path(), MOVES);
        let (mut x, mut turn) = (0.0, 0.0);
        for _ in 0..5 {
            later(100, cx);
            let (_, dot) = shown("mod-clock-move-mark1", cx);
            let (_, arc) = shown("mod-clock-move-mark2", cx);
            let (nx, nturn) = (dot.looped.unwrap(), arc.turn);
            assert!(nx > x && nx - x < 15.0, "{x} -> {nx}: a step, not a jump");
            assert!(nturn > turn, "{turn} -> {nturn}");
            (x, turn) = (nx, nturn);
        }
        // The dot itself moved on screen.
        let dot = at("mod-clock-move-mark1", cx);
        let quads = cx.update(|window, _| window.painted_quads());
        let scale = cx.update(|window, _| window.scale_factor());
        let left = f32::from(dot.left()) * scale;
        assert!(
            quads.iter().any(|q| (q.bounds.origin.x.0 - left - x * scale).abs() < 1.0),
            "no quad {x} px right of the part's place"
        );
        quiet(&said);
    }

    #[gpui::test]
    fn a_frame_changes_only_the_moving_parts(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ column: ['still',
            { mark: 'done', loop: { property: 'opacity', from: 0.2, to: 1, period: 1000 } }] });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        let part = at("mod-clock-move-mark1", cx);
        let scale = cx.update(|window, _| window.scale_factor());
        let outside = |cx: &mut VisualTestContext| {
            let quads = cx.update(|window, _| window.painted_quads());
            let inside = |q: &gpui::Quad| {
                let b = q.bounds;
                b.origin.x.0 >= f32::from(part.left()) * scale - 1.0
                    && b.origin.y.0 >= f32::from(part.top()) * scale - 1.0
                    && b.origin.x.0 + b.size.width.0 <= f32::from(part.right()) * scale + 1.0
                    && b.origin.y.0 + b.size.height.0 <= f32::from(part.bottom()) * scale + 1.0
            };
            let (inside, outside): (Vec<_>, Vec<_>) = quads.into_iter().partition(inside);
            let look =
                |q: &gpui::Quad| format!("{:?} {:?} {:?}", q.bounds, q.background, q.border_color);
            (
                inside.iter().map(look).collect::<Vec<_>>(),
                outside.iter().map(look).collect::<Vec<_>>(),
            )
        };
        // The window's own fades at its start are over: gpui runs them on the real clock.
        std::thread::sleep(Duration::from_millis(1500));
        later(1000, cx);
        let (dot_before, rest_before) = outside(cx);
        later(300, cx);
        let (dot_after, rest_after) = outside(cx);
        assert_ne!(dot_before, dot_after, "the part did not change");
        assert_eq!(rest_before, rest_after, "something besides the part changed");
    }

    #[gpui::test]
    fn motion_pauses_in_the_background_and_while_hidden(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx, _said) = moving_tab(cx, tmp.path(), MOVES);
        later(300, cx);
        let played = shown("mod-clock-move-mark1", cx).0;
        assert!(played >= 200.0, "{played}");
        // The window in the background: it stands.
        cx.deactivate_window();
        later(2000, cx);
        assert_eq!(shown("mod-clock-move-mark1", cx).0, played);
        cx.update(|window, _| window.activate_window());
        later(300, cx);
        let back = shown("mod-clock-move-mark1", cx).0;
        assert!(back > played && back <= played + 300.0, "{played} -> {back}");
        // Its tab hidden behind Files, then shown again: it goes on where it stood.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        draw(cx);
        later(5000, cx);
        let point = at("side-tab-mod-clock", cx).center();
        cx.simulate_click(point, Modifiers::none());
        draw(cx);
        let again = shown("mod-clock-move-mark1", cx).0;
        assert!(again >= back && again <= back + 300.0, "{back} -> {again}");
        later(300, cx);
        assert!(shown("mod-clock-move-mark1", cx).0 > again, "it goes on");
    }

    /// #1021: with motion off `frames` show their first frame, and a loop leaves its part at rest
    /// (opaque, unmoved, its own size), not at its `from`.
    #[gpui::test]
    fn less_motion_shows_the_first_frame_and_parts_at_rest(cx: &mut TestAppContext) {
        use manifold_core::motion::{Mode, Motion, Speed};
        let tmp = tempfile::tempdir().unwrap();
        let main = "const loop = (property, from, to) => ({ property, from, to, period: 1000 });
            manifold.show({ column: [
                { frames: ['one', 'two', 'three'], ms: 500 },
                { mark: 'done', loop: loop('x', 30, 40) },
                { mark: 'working', spin: 800 },
                { mark: 'done', loop: loop('size', 2, 40) },
                { progress: 1, loop: loop('opacity', 0, 0.5) },
            ] });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        later(700, cx);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 1);
        let off = Motion { mode: Mode::Off, speed: Speed::Normal };
        cx.update(|_, cx| manifold_ui::motion::set(cx, off));
        draw(cx);
        later(1500, cx);
        assert_eq!(shown("mod-clock-move-frames1", cx).1.frame, 0);
        assert_eq!(shown("mod-clock-move-mark2", cx).1.turn, 0.0);
        let (scale, quads) = cx.update(|window, _| (window.scale_factor(), window.painted_quads()));
        let accent = hsla(cx.update(|_, cx| manifold_ui::chrome(cx).accent));
        // A dot at its place and 10 px wide, both the shifted and the sized one.
        for key in ["mod-clock-move-mark1", "mod-clock-move-mark3"] {
            let place = at(key, cx);
            let (left, top) = (f32::from(place.left()) * scale, f32::from(place.top()) * scale);
            let rests = |q: &&gpui::Quad| {
                (q.bounds.origin.x.0 - left).abs() < 1.0
                    && (q.bounds.origin.y.0 - top).abs() < 1.0
                    && (q.bounds.size.width.0 - 10.0 * scale).abs() < 1.0
            };
            assert!(quads.iter().any(|q| rests(&q)), "{key} is not at rest");
        }
        // The bar in its full colour, though its loop starts unseen.
        let bar = at("mod-clock-move-progress1", cx);
        let (top, wide) = (f32::from(bar.top()) * scale, f32::from(bar.size.width) * scale);
        let full = |q: &gpui::Quad| {
            (q.bounds.origin.y.0 - top).abs() < 1.0
                && (q.bounds.size.width.0 - wide).abs() < 1.0
                && q.background == accent.into()
        };
        assert!(quads.iter().any(full), "the bar is not opaque");
    }

    #[gpui::test]
    fn a_transition_slides_a_progress_to_its_new_value(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const view = (p) => ({ column: [{ progress: p, transition: 400 },
            { button: 'Go', onClick: () => manifold.show(view(1)) }] });
            manifold.show(view(0));";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        assert_eq!(shown("mod-clock-move-progress1", cx).1.change, 1.0, "nothing changed yet");
        let point = at("button:mod-clock-button-1", cx).center();
        cx.simulate_click(point, Modifiers::none());
        next_view(&said, cx);
        later(200, cx);
        let (_, m) = shown("mod-clock-move-progress1", cx);
        assert_eq!(m.from_progress, Some(0.0));
        assert!(m.change > 0.3 && m.change < 1.0, "{}", m.change);
        later(300, cx);
        assert_eq!(shown("mod-clock-move-progress1", cx).1.change, 1.0, "it arrived");
    }

    #[gpui::test]
    fn a_change_in_the_background_lands_at_once(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const view = (t) => ({ column: [{ text: t, transition: 400 },
            { button: 'Go', onClick: () => manifold.show(view('two')) }] });
            manifold.show(view('one'));";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        let point = at("button:mod-clock-button-1", cx).center();
        cx.deactivate_window();
        cx.simulate_click(point, Modifiers::none());
        next_view(&said, cx);
        // Nothing would draw its next frame: it shows whole, not faded in midway.
        assert_eq!(shown("mod-clock-move-text1", cx).1.change, 1.0);
    }

    /// How many wakes the moving parts ask for within `ms` of the test clock, drawn every 50 ms.
    fn wakes(ms: u64, cx: &mut VisualTestContext) -> usize {
        let before = super::super::mod_motion::asked();
        later_by(ms, 50, cx);
        super::super::mod_motion::asked() - before
    }

    #[gpui::test]
    fn frames_ask_for_their_own_wake_and_none_in_the_background(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ frames: ['one', 'two'], ms: 300 });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        assert!(wakes(1000, cx) >= 3, "the frames asked for no wake");
        // Its timer itself wakes it, with no draw in between.
        let woke = super::super::mod_motion::woke();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(super::super::mod_motion::woke(), woke + 1, "the timer did not fire");
        draw(cx);
        assert!(shown("mod-clock-move", cx).0 >= 900.0, "its clock ran");
        cx.deactivate_window();
        draw(cx);
        assert_eq!(wakes(2000, cx), 0, "it asked for a wake in the background");
    }

    #[gpui::test]
    fn a_loop_asks_for_every_frame_only_while_it_may_move(cx: &mut TestAppContext) {
        use manifold_core::motion::{Mode, Motion, Speed};
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ mark: 'done', loop: { property: 'x', from: 0, to: 40, period: 1000 } });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        assert!(wakes(500, cx) >= 10, "the loop asked for no frames");
        let off = Motion { mode: Mode::Off, speed: Speed::Normal };
        cx.update(|_, cx| manifold_ui::motion::set(cx, off));
        draw(cx);
        assert_eq!(wakes(1000, cx), 0, "it asked for frames with motion off");
    }

    /// #1078 F1: a button's function gets a new id on every `show`; that alone is no change.
    #[gpui::test]
    fn a_new_click_alone_starts_no_transition(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "let n = 0;
            const view = () => ({ column: [
                { button: 'Go', onClick: () => manifold.show(view()) },
                { row: [n++ < 2 ? 'Build' : 'Done', { button: 'Retry', onClick: () => {} }],
                  transition: 400 }] });
            manifold.show(view());";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        let again = |cx: &mut VisualTestContext| {
            let point = at("button:mod-clock-button-1", cx).center();
            cx.simulate_click(point, Modifiers::none());
            next_view(&said, cx);
            shown("mod-clock-move-row1", cx).1.change
        };
        assert_eq!(again(cx), 1.0, "the same view faded in again");
        assert!(again(cx) < 1.0, "a changed text did not fade in");
    }

    /// #1078 F2: what is added before a moving part does not make it another one.
    #[gpui::test]
    fn a_moving_part_stays_the_same_when_others_come_before_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const view = (names, p) => ({ column: [
                ...names, ...names.map((n) => ({ row: [{ mark: 'idle' }, n] })),
                { progress: p, transition: 400 },
                { row: [{ button: 'Go', onClick: () => manifold.show(view(['a', 'b'], 1)) }] },
                { mark: 'done', loop: { property: 'x', from: 0, to: 40, period: 1000 } }] });
            manifold.show(view(['a'], 0));";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        later(600, cx);
        let (played, _) = shown("mod-clock-move-mark1", cx);
        assert!(played >= 500.0, "{played}");
        let point = at("button:mod-clock-button-3", cx).center();
        cx.simulate_click(point, Modifiers::none());
        next_view(&said, cx);
        let (_, bar) = shown("mod-clock-move-progress1", cx);
        assert_eq!(bar.from_progress, Some(0.0), "the bar jumped");
        assert!(bar.change < 1.0, "{}", bar.change);
        assert!(shown("mod-clock-move-mark1", cx).0 >= played, "the loop started over");
    }

    /// #1078 F3: a turn shows on the working arc alone.
    #[gpui::test]
    fn a_spin_asks_for_frames_only_on_the_arc(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const view = (state) => ({ column: [{ mark: state, spin: 800 },
            { button: 'Go', onClick: () => manifold.show(view('working')) }] });
            manifold.show(view('done'));";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        assert_eq!(wakes(500, cx), 0, "a round mark asked for frames");
        let point = at("button:mod-clock-button-1", cx).center();
        cx.simulate_click(point, Modifiers::none());
        next_view(&said, cx);
        assert!(wakes(500, cx) >= 10, "the arc asked for no frames");
    }

    /// The wheel over the mod's tab, `by` px down.
    fn scroll(by: f32, cx: &mut VisualTestContext) {
        let position = at("mod-tab-clock", cx).center();
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-by))),
            ..Default::default()
        });
        draw(cx);
    }

    /// #1078 F5: a part scrolled out of view stands still and asks for nothing, and goes on once
    /// it is scrolled back.
    #[gpui::test]
    fn a_part_scrolled_out_of_view_pauses(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ column: [...Array(200).fill('line'),
            { mark: 'done', loop: { property: 'x', from: 0, to: 40, period: 1000 } },
            { frames: ['one', 'two'], ms: 100 }] });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        assert_eq!(wakes(1000, cx), 0, "it asked for frames out of view");
        let (stood, _) = shown("mod-clock-move-mark1", cx);
        scroll(100_000.0, cx);
        assert!(wakes(500, cx) >= 20, "back in view, both ask");
        let (played, _) = shown("mod-clock-move-mark1", cx);
        assert!(played > stood && played <= stood + 600.0, "{stood} -> {played}");
        scroll(-100_000.0, cx);
        assert_eq!(wakes(1000, cx), 0, "it asked for frames out of view again");
    }

    /// #1078 F5: a loop that takes its part out of view, and a frame with nothing in it, come back.
    #[gpui::test]
    fn a_part_its_own_motion_hides_goes_on(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "manifold.show({ column: [
            { mark: 'done', loop: { property: 'y', from: 0, to: -200, period: 1000 } },
            { frames: ['x', { row: [] }], ms: 200 }] });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        later_by(2000, 50, cx);
        for key in ["mod-clock-move-mark1", "mod-clock-move-frames1"] {
            let (played, _) = shown(key, cx);
            assert!(played >= 1900.0, "{key} stopped at {played}");
        }
    }

    /// #1078 F6: a mark that grows and shrinks keeps the room of its largest size.
    #[gpui::test]
    fn a_size_loop_moves_nothing_beside_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const still = { text: 'x', transition: 100 };
            manifold.show({ column: [
                { row: [{ mark: 'done', loop: { property: 'size', from: 6, to: 40, period: 1000 } },
                    still] },
                still] });";
        let (_view, cx, _said) = moving_tab(cx, tmp.path(), main);
        let places = |cx: &mut VisualTestContext| {
            (at("mod-clock-move-row1-text1", cx), at("mod-clock-move-text1", cx))
        };
        let before = places(cx);
        for _ in 0..5 {
            later(100, cx);
            assert_eq!(places(cx), before, "its size moved what is beside it");
        }
        let size = shown("mod-clock-move-row1-mark1", cx).1.looped;
        assert!(size.is_some_and(|s| s > 30.0), "{size:?}: it did not grow");
    }

    /// #1078 F7: faster frames do not wait for the slow frames' timer.
    #[gpui::test]
    fn a_sooner_frame_does_not_wait_for_a_later_ones_timer(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const view = (ms) => ({ column: [{ frames: ['one', 'two'], ms },
            { button: 'Go', onClick: () => manifold.show(view(60)) }] });
            manifold.show(view(2000));";
        let (_view, cx, said) = moving_tab(cx, tmp.path(), main);
        let point = at("button:mod-clock-button-1", cx).center();
        cx.simulate_click(point, Modifiers::none());
        next_view(&said, cx);
        let woke = super::super::mod_motion::woke();
        cx.executor().advance_clock(Duration::from_millis(70));
        cx.run_until_parked();
        assert_eq!(super::super::mod_motion::woke(), woke + 1, "its frame's timer did not fire");
        // The slow one it took the place of fires no more.
        cx.deactivate_window();
        cx.executor().advance_clock(Duration::from_millis(70));
        cx.run_until_parked();
        let woke = super::super::mod_motion::woke();
        cx.executor().advance_clock(Duration::from_millis(2000));
        cx.run_until_parked();
        assert_eq!(super::super::mod_motion::woke(), woke, "the old timer fired too");
    }

    /// Acceptance (#1020): someone else's mod's notice says, in this order, where it came from,
    /// that it runs with the user's rights unsandboxed and unreviewed, what the scan found, and
    /// then offers Turn on and No.
    #[test]
    fn a_notice_says_it_is_not_reviewed_before_what_the_scan_found() {
        for origin in [Origin::Gallery, Origin::Link, Origin::Sync, Origin::Unknown] {
            let card = crate::mods::Card {
                id: "ci".into(),
                name: "CI".into(),
                lines: vec!["Reaches the network".into()],
                origin,
                hash: String::new(),
            };
            let (title, lines) = card_text(&card, "In a tab");
            assert!(title.ends_with(": CI"), "{title}");
            assert_eq!(lines, [NOT_REVIEWED, "Reaches the network", "In a tab"]);
            let bare = crate::mods::Card { lines: Vec::new(), ..card };
            assert_eq!(
                card_text(&bare, "In a tab").1[..2],
                [NOT_REVIEWED, "Found nothing beyond drawing"]
            );
        }
    }
}
