//! Who answers and how, in one card: the agent, its model, how hard it thinks, what it may do.
//! Another agent is only looked at until the user starts it; the freest mode takes a second click.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, deferred, div, point,
    px,
};
use trunkr_chat::families::{self, Family};
use trunkr_chat::model::Chat;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{
    Button, ButtonVariant, FieldLook, Place, Popup, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, cut_text, hsla,
};

use super::menus::popover;
use super::{Card, ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;

const WIDE: f32 = 660.0;
const HIGH: f32 = 234.0;
const COLUMNS: usize = 5;
/// The names at the left of the lines.
const NAMES: f32 = 84.0;
const LINE: f32 = 44.0;
const EFFORT: f32 = 50.0;
const FOOT: f32 = 43.0;
/// More families than the line has room for are searched.
const MANY: usize = 10;

const AGENT: usize = 0;
const MODEL: usize = 1;
const EFFORTS: usize = 2;
const MODE: usize = 3;

/// What stands in place of the lines below the one it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Under {
    Agents,
    Older,
}

pub(super) struct Picker {
    /// The agent looked at.
    look: &'static AgentDef,
    /// The line the keys are at.
    line: usize,
    under: Option<Under>,
    find: Option<(Entity<TextField>, Subscription)>,
    /// The freest mode was clicked once.
    full: Option<String>,
    /// What is pointed at says this.
    says: Option<SharedString>,
    /// Where the line of the efforts lies.
    ruler: Rc<Cell<Bounds<Pixels>>>,
}

impl Picker {
    /// Whether Esc first goes back within it.
    pub(super) fn goes_back(&self) -> bool {
        self.under.is_some() || self.find.is_some() || self.full.is_some()
    }
}

/// `Extra high` for `xhigh`.
pub(super) fn effort_words(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_owned(),
        _ => {
            let mut letters = effort.chars();
            letters.next().map_or(String::new(), |c| c.to_uppercase().chain(letters).collect())
        }
    }
}

/// The model each family shows: the one in use where it is of it, else its newest.
fn leads(all: &[Family], now: Option<usize>) -> Vec<usize> {
    let lead = |f: &Family| now.filter(|n| f.models.contains(n)).unwrap_or(f.models[0]);
    all.iter().map(lead).collect()
}

fn model_at(chat: &Chat) -> Option<usize> {
    let now = chat.model_now()?;
    let at = chat.models.iter().position(|m| m.id == now.id)?;
    // The default is the model it stands for, where the list has that.
    if chat.models[at].id == "default" {
        families::default(&chat.models).or(Some(at))
    } else {
        Some(at)
    }
}

/// Which of `n` stops lies nearest to `x` on a line `wide`, the stops in the middle of equal parts.
fn stop_at(x: f32, wide: f32, n: usize) -> usize {
    ((x / wide.max(1.0) * n as f32).floor().max(0.0) as usize).min(n.saturating_sub(1))
}

impl ChatView {
    /// The other agents of this device that can talk in a chat or a terminal.
    pub(super) fn others<'a>(
        &self,
        cx: &'a gpui::App,
    ) -> impl Iterator<Item = &'static AgentDef> + use<'a> {
        let own = self.agent.id;
        crate::agents::found(cx).iter().map(|(def, _)| *def).filter(move |def| def.id != own)
    }

    pub(super) fn open_picker(
        &mut self,
        look: Option<&'static AgentDef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = Picker {
            look: look.unwrap_or(self.agent),
            line: if look.is_some() { AGENT } else { MODEL },
            under: None,
            find: None,
            full: None,
            says: None,
            ruler: Rc::default(),
        };
        self.open_card(Card::Picker(picker), window, cx);
        // Another list of agents may be there since the last look.
        crate::agents::look(cx);
        if look.is_none() && families::families(&self.chat().models).len() > MANY {
            self.find_model("", window, cx);
        }
    }

    fn picker(&mut self) -> Option<&mut Picker> {
        match &mut self.card {
            Some(Card::Picker(picker)) => Some(picker),
            _ => None,
        }
    }

    /// Turns the line of models into a field, `text` in it.
    fn find_model(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let options =
                TextFieldOptions { placeholder: "Find a model".into(), ..Default::default() };
            TextField::new(options, cx).look(FieldLook::Find)
        });
        field.update(cx, |field, cx| field.set_text(text, cx));
        let sub = cx.subscribe_in(&field, window, |this, field, e: &TextFieldEvent, window, cx| {
            if matches!(e, TextFieldEvent::Submit) {
                let find = field.read(cx).text(cx);
                let first = families::search(&this.chat().models, &find).first().copied();
                if let Some(first) = first {
                    this.pick_model(first, cx);
                    this.close_card(window, cx);
                }
            }
            cx.notify();
        });
        window.focus(&field.focus_handle(cx), cx);
        if let Some(picker) = self.picker() {
            (picker.find, picker.under, picker.line) = (Some((field, sub)), None, MODEL);
        }
        cx.notify();
    }

    fn pick_model(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(id) = self.chat().models.get(at).map(|m| m.id.clone()) else { return };
        if let Some(picker) = self.picker() {
            picker.under = None;
        }
        self.set_model(&id, cx);
    }

    fn pick_effort(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(effort) = self.efforts().get(at).cloned() else { return };
        if self.chat().effort.as_deref() != Some(&effort) {
            self.talk.engine.set_now(epoch_now_ms());
            self.talk.engine.set_effort(&effort);
            self.changed(cx);
        }
    }

    /// `sure`: this is the click on "Turn on".
    fn pick_mode(&mut self, id: &str, sure: bool, cx: &mut Context<Self>) {
        let Some(mode) = self.chat().modes.iter().find(|m| m.id == id).cloned() else { return };
        let on = self.chat().mode.as_deref() == Some(id);
        if let Some(picker) = self.picker() {
            picker.line = MODE;
            picker.full = None;
            if mode.full && !on && !sure {
                picker.full = Some(mode.id);
                return cx.notify();
            }
        }
        if !on {
            self.talk.engine.set_now(epoch_now_ms());
            self.talk.engine.set_mode(id);
            self.changed(cx);
        }
        cx.notify();
    }

    fn look_at(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker() {
            (picker.look, picker.line) = (def, AGENT);
            (picker.under, picker.find, picker.full, picker.says) = (None, None, None, None);
        }
        cx.notify();
    }

    fn start_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.agent.id;
        let Some(def) = self.picker().map(|p| p.look).filter(|def| def.id != own) else { return };
        self.close_card(window, cx);
        cx.emit(ChatEvent::Asks(ChatAsks::HandTo(def)));
    }

    fn efforts(&self) -> Vec<String> {
        self.chat().model_now().map(|m| m.efforts.clone()).unwrap_or_default()
    }

    pub(super) fn picker_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = self.agent.id;
        let Some(picker) = self.picker() else { return };
        let (line, here) = (picker.line, picker.look.id == own);
        let key = e.keystroke.key.as_str();
        match key {
            "escape" => {
                (picker.under, picker.full) = (None, None);
                if picker.find.take().is_some() {
                    window.focus(&self.over, cx);
                }
            }
            "up" => picker.line = line.saturating_sub(1),
            "down" => picker.line = if here { (line + 1).min(MODE) } else { AGENT },
            "enter" if !here => return self.start_other(window, cx),
            "enter" => return self.close_card(window, cx),
            "left" | "right" => {
                let by = if key == "left" { -1 } else { 1 };
                let next = |at: Option<usize>, n: usize| match at {
                    Some(at) => at.checked_add_signed(by).filter(|at| *at < n),
                    None => (n > 0).then_some(0),
                };
                match line {
                    AGENT => {
                        let look = picker.look;
                        let all: Vec<_> =
                            std::iter::once(self.agent).chain(self.others(cx)).collect();
                        let at = all.iter().position(|def| def.id == look.id);
                        if let Some(to) = next(at, all.len()) {
                            self.look_at(all[to], cx);
                        }
                    }
                    MODEL => {
                        let chat = self.chat();
                        let now = model_at(chat);
                        let shown = leads(&families::families(&chat.models), now);
                        let at = now.and_then(|now| shown.iter().position(|m| *m == now));
                        if let Some(to) = next(at, shown.len()) {
                            self.pick_model(shown[to], cx);
                        }
                    }
                    EFFORTS => {
                        let all = self.efforts();
                        let at = self.chat().effort.clone();
                        let at = all.iter().position(|e| Some(e) == at.as_ref());
                        if let Some(to) = next(at, all.len()) {
                            self.pick_effort(to, cx);
                        }
                    }
                    _ => {
                        // The keys never reach the freest one.
                        let chat = self.chat();
                        let all: Vec<&str> =
                            chat.modes.iter().filter(|m| !m.full).map(|m| m.id.as_str()).collect();
                        let at = all.iter().position(|id| chat.mode.as_deref() == Some(id));
                        if let Some(to) = next(at, all.len()) {
                            let id = all[to].to_owned();
                            self.pick_mode(&id, false, cx);
                        }
                    }
                }
            }
            _ if here && !e.keystroke.modifiers.control && !e.keystroke.modifiers.platform => {
                let typed = e.keystroke.key_char.clone();
                if let Some(typed) = typed.filter(|t| !t.trim().is_empty()) {
                    return self.find_model(&typed, window, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// The one switch in the field: who answers, how hard, and what it may do.
    pub(super) fn render_pick(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.chat();
        let model = chat.model_now().map(|_| model_at(chat)).and_then(|at| chat.models.get(at?));
        let model = model.map(|m| m.name.clone()).or(chat.model.clone());
        let effort = chat.effort.as_deref().filter(|e| !e.is_empty()).map(effort_words);
        let mode = chat.mode.as_deref().and_then(|id| chat.modes.iter().find(|m| m.id == id));
        let narrow = self.list.viewport_bounds().size.width < px(420.0);
        let whole = [model.clone(), effort.clone(), mode.map(|m| m.name.clone())];
        let whole: Vec<String> = whole.into_iter().flatten().collect();
        let dot = || div().flex_none().text_color(hsla(t.text_faint)).child("\u{b7}");
        let at = self.chip_at.clone();
        let open = matches!(self.card, Some(Card::Picker(_)));
        let chip = div()
            .id("chat-pick")
            .debug_selector(|| "chat-pick".into())
            .relative()
            .flex()
            .items_center()
            .gap(px(5.0))
            .h(px(26.0))
            .min_w(px(0.0))
            .px(px(7.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .text_color(hsla(t.text_dim))
            .when(open, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icons::agent_mark(self.agent.id, 14.0, icons::agent_colour(self.agent.id, t)))
            .child(
                cut_text("chat-pick-model", model.unwrap_or_else(|| self.agent.name.to_owned()))
                    .min_w(px(20.0))
                    .text_color(hsla(t.text)),
            )
            .when_some(effort.filter(|_| !narrow), |d, effort| {
                d.child(dot()).child(div().flex_none().child(effort))
            })
            .when_some(mode, |d, mode| {
                d.child(dot()).child(
                    div()
                        .flex_none()
                        .when(mode.full, |d| d.text_color(hsla(t.danger.readable_on(t.bg_elev))))
                        .child(mode.name.clone()),
                )
            })
            .child(icons::icon(icons::CHEVRON, 11.0).flex_none().text_color(hsla(t.text_faint)))
            .child(gpui::canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_click(cx.listener(|this, _, window, cx| match this.card {
                Some(Card::Picker(_)) => this.close_card(window, cx),
                _ => this.open_picker(None, window, cx),
            }));
        let tip = if whole.is_empty() {
            self.agent.name.to_owned()
        } else {
            format!("{}: {}", self.agent.name, whole.join(", "))
        };
        Tip::new("chat-pick-tip", tip, chip).above().min_w(px(0.0)).into_any_element()
    }

    /// A choice of the card; `says` stands in its last line while it is pointed at.
    fn cell(
        &self,
        id: (&'static str, usize),
        chosen: bool,
        says: Option<SharedString>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || format!("{}-{}", id.0, id.1))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .h(px(32.0))
            .px(px(6.0))
            .min_w(px(0.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_color(hsla(if chosen { t.text } else { t.text_dim }))
            .when(chosen, |d| d.bg(hsla(t.bg_active)))
            .when(!chosen, |d| {
                d.hover(|s| s.bg(hsla(t.bg_active.with_alpha(0.45))).text_color(hsla(t.text)))
            })
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if let Some(picker) = this.picker() {
                    let new = says.clone().filter(|_| *over);
                    if picker.says != new {
                        picker.says = new;
                        cx.notify();
                    }
                }
            }))
    }

    pub(super) fn render_picker(
        &self,
        picker: &Picker,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = self.field_at.get();
        let wide = px(WIDE).min(field.size.width);
        let narrow = wide < px(500.0);
        let own = picker.look.id == self.agent.id;
        let line = |n: usize, name: &'static str, high: f32| {
            let here = picker.line == n && picker.find.is_none();
            div().flex().flex_none().items_center().h(px(high)).when(!narrow, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(NAMES))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(if here { t.text } else { t.text_faint }))
                        .child(name),
                )
            })
        };
        let column = || div().flex_1().flex_basis(px(0.0)).min_w(px(0.0));
        let body = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(self.agent_line(line(AGENT, "Agent", LINE), column, picker, narrow, t, cx))
            .map(|d| match (own, picker.under) {
                (false, _) => d.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .when(!narrow, |d| d.pl(px(NAMES)))
                        .text_color(hsla(t.text_dim))
                        .child(format!("Its models show once {} runs.", picker.look.name)),
                ),
                (_, Some(Under::Agents)) => d.child(self.agent_list(picker, narrow, t, cx)),
                _ => d
                    .child(self.model_line(line(MODEL, "Model", LINE), column, picker, t, cx))
                    .map(|d| match (&picker.find, picker.under) {
                        (Some((field, _)), _) => {
                            let find = field.read(cx).text(cx);
                            d.child(self.model_list(&find, narrow, t, cx))
                        }
                        (_, Some(Under::Older)) => d.child(self.older_list(column, narrow, t, cx)),
                        _ => d
                            .child(self.effort_line(
                                line(EFFORTS, "Effort", EFFORT),
                                picker,
                                narrow,
                                t,
                                cx,
                            ))
                            .child(self.mode_line(
                                line(MODE, "Permission", LINE),
                                picker,
                                narrow,
                                t,
                                cx,
                            )),
                    }),
            });
        let card = popover(t)
            .id("chat-picker")
            .debug_selector(|| "chat-picker".into())
            .track_focus(&self.over)
            .on_key_down(cx.listener(Self::card_key))
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, window, cx| {
                // The chip's own click closes it.
                if !this.chip_at.get().contains(&e.position) {
                    this.close_card(window, cx);
                }
            }))
            .w(wide)
            .h(px(HIGH))
            .flex()
            .flex_col()
            .px(px(tokens::SPACE_MD))
            .pt(px(tokens::SPACE_SM))
            .text_size(px(if narrow { tokens::UI_FONT_XS } else { tokens::UI_FONT_SM }))
            .child(body)
            .child(self.picker_foot(picker, own, t, cx));
        let place = Place::Above(point(field.left(), field.top() - px(tokens::SPACE_XS)));
        deferred(Popup::new(place).child(card)).into_any_element()
    }

    fn agent_cell(
        &self,
        i: usize,
        def: &'static AgentDef,
        picker: &Picker,
        bare: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chosen = def.id == picker.look.id;
        let mark = icons::agent_mark(def.id, 15.0, icons::agent_colour(def.id, t));
        let cell = self
            .cell(("pick-agent", i), chosen, None, t, cx)
            .child(div().flex_none().child(mark))
            .when(!bare, |d| d.child(cut_text(("pick-agent-name", i), def.name).min_w(px(0.0))))
            .on_click(cx.listener(move |this, _, _, cx| this.look_at(def, cx)));
        match bare {
            true => Tip::new(("pick-agent-tip", i), def.name, cell).into_any_element(),
            false => cell.into_any_element(),
        }
    }

    fn agent_line(
        &self,
        line: gpui::Div,
        column: impl Fn() -> gpui::Div,
        picker: &Picker,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let all: Vec<&'static AgentDef> =
            std::iter::once(self.agent).chain(self.others(cx)).collect();
        let more = all.len() > COLUMNS;
        let mut shown: Vec<_> = all.iter().take(if more { COLUMNS - 1 } else { COLUMNS }).collect();
        // The one looked at always has its place.
        if let Some(look) = all.iter().find(|def| def.id == picker.look.id)
            && !shown.iter().any(|def| def.id == look.id)
        {
            shown.pop();
            shown.push(look);
        }
        let empty = COLUMNS - shown.len() - usize::from(more);
        let cells: Vec<AnyElement> = shown
            .into_iter()
            .enumerate()
            .map(|(i, def)| self.agent_cell(i, def, picker, narrow, t, cx))
            .collect();
        line.children(cells.into_iter().map(|cell| column().child(cell)))
            .when(more, |d| {
                let open = picker.under == Some(Under::Agents);
                d.child(column().child(self.unfold(
                    "pick-more",
                    "More",
                    Under::Agents,
                    open,
                    t,
                    cx,
                )))
            })
            .children((0..empty).map(|_| column()))
    }

    fn unfold(
        &self,
        id: &'static str,
        label: &'static str,
        under: Under,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let icon = if open { icons::CHEVRON_UP } else { icons::CHEVRON };
        self.cell((id, 0), open, None, t, cx)
            .child(label)
            .child(icons::icon(icon, 11.0).text_color(hsla(t.text_faint)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(picker) = this.picker() {
                    picker.under = if picker.under == Some(under) { None } else { Some(under) };
                    picker.full = None;
                }
                cx.notify();
            }))
    }

    fn agent_list(
        &self,
        picker: &Picker,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let all: Vec<&'static AgentDef> =
            std::iter::once(self.agent).chain(self.others(cx)).collect();
        let cells: Vec<AnyElement> = all
            .into_iter()
            .enumerate()
            .skip(COLUMNS - 1)
            .map(|(i, def)| {
                let cell = self.agent_cell(i + 10, def, picker, false, t, cx);
                div().w(gpui::relative(1.0 / 3.0)).child(cell).into_any_element()
            })
            .collect();
        div()
            .id("pick-agents")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .when(!narrow, |d| d.pl(px(NAMES)))
            .flex()
            .flex_wrap()
            .content_start()
            .children(cells)
            .into_any_element()
    }

    fn model_line(
        &self,
        line: gpui::Div,
        column: impl Fn() -> gpui::Div,
        picker: &Picker,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let chat = self.chat();
        if let Some((field, _)) = &picker.find {
            let hits = families::search(&chat.models, &field.read(cx).text(cx)).len();
            let all = families::search(&chat.models, "").len();
            return line.child(div().flex_1().child(field.clone())).child(
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(format!("{hits} of {all}")),
            );
        }
        let all = families::families(&chat.models);
        if all.is_empty() {
            let words = chat.model.clone().unwrap_or_else(|| "It offers no other".to_owned());
            return line
                .child(div().px(px(tokens::SPACE_SM)).text_color(hsla(t.text_dim)).child(words));
        }
        let now = model_at(chat);
        let older = all.iter().any(|f| f.models.len() > 1);
        let room = if older || all.len() > COLUMNS { COLUMNS - 1 } else { COLUMNS };
        let mut shown = leads(&all, now);
        // The one in use always has its place.
        if let Some(at) = now.and_then(|now| shown.iter().position(|m| *m == now))
            && at >= room
        {
            shown.swap(at, room - 1);
        }
        shown.truncate(room);
        let default = families::default(&chat.models);
        let empty = room - shown.len();
        let cells: Vec<AnyElement> = shown
            .into_iter()
            .map(|m| {
                let model = &chat.models[m];
                let says = match default == Some(m) {
                    true => format!("The default of {}", self.agent.name),
                    false => model.about.clone(),
                };
                let says = Some(SharedString::from(says)).filter(|s| !s.is_empty());
                self.cell(("pick-model", m), now == Some(m), says, t, cx)
                    .child(cut_text(("pick-model-name", m), model.name.clone()).min_w(px(0.0)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(picker) = this.picker() {
                            picker.line = MODEL;
                        }
                        this.pick_model(m, cx)
                    }))
                    .into_any_element()
            })
            .collect();
        line.children(cells.into_iter().map(|cell| column().child(cell)))
            .children((0..empty).map(|_| column()))
            .when(room < COLUMNS, |d| {
                d.child(column().map(|d| {
                    if all.len() > room {
                        return d.child(
                            self.cell(("pick-find", 0), false, None, t, cx)
                                .child(
                                    icons::icon(icons::SEARCH, 13.0).text_color(hsla(t.text_dim)),
                                )
                                .child("All")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.find_model("", window, cx)
                                })),
                        );
                    }
                    let open = picker.under == Some(Under::Older);
                    d.child(self.unfold("pick-older", "Older", Under::Older, open, t, cx))
                }))
            })
    }

    /// The models that hold the words typed, one under the other.
    fn model_list(
        &self,
        find: &str,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self.chat();
        let now = model_at(chat);
        let rows: Vec<AnyElement> = families::search(&chat.models, find)
            .into_iter()
            .map(|m| {
                let model = &chat.models[m];
                let about = if model.about.is_empty() { &model.id } else { &model.about };
                self.cell(("pick-found", m), now == Some(m), None, t, cx)
                    .h(px(30.0))
                    .w_full()
                    .justify_start()
                    .px(px(tokens::SPACE_SM))
                    .child(cut_text(("pick-found-name", m), model.name.clone()).flex_none())
                    .child(
                        cut_text(("pick-found-about", m), about.clone())
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_model(m, cx);
                        this.close_card(window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        div()
            .id("pick-models")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .when(!narrow, |d| d.pl(px(NAMES - tokens::SPACE_SM)))
            .when(rows.is_empty(), |d| {
                d.child(
                    div()
                        .p(px(tokens::SPACE_SM))
                        .text_color(hsla(t.text_faint))
                        .child("Nothing found"),
                )
            })
            .children(rows)
            .into_any_element()
    }

    /// Under each family what came before its newest.
    fn older_list(
        &self,
        column: impl Fn() -> gpui::Div,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self.chat();
        let now = model_at(chat);
        let all = families::families(&chat.models);
        let shown = leads(&all, now);
        let columns: Vec<gpui::Div> = (0..COLUMNS)
            .map(|i| {
                let Some(family) = all.get(i).filter(|_| i < COLUMNS - 1) else { return column() };
                let rest = family.models.iter().filter(|m| **m != shown[i]);
                let rest: Vec<AnyElement> = rest
                    .map(|m| {
                        let (m, model) = (*m, &chat.models[*m]);
                        let says = Some(SharedString::from(model.name.clone()));
                        self.cell(("pick-old", m), false, says, t, cx)
                            .h(px(25.0))
                            .mb(px(1.0))
                            .child(families::version(model))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_model(m, cx)))
                            .into_any_element()
                    })
                    .collect();
                column().children(rest)
            })
            .collect();
        div()
            .id("pick-older-list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .when(!narrow, |d| d.pl(px(NAMES)))
            .child(div().flex().items_start().children(columns))
            .into_any_element()
    }

    fn effort_line(
        &self,
        line: gpui::Div,
        picker: &Picker,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let all = self.efforts();
        if all.is_empty() {
            let words = "Not for this model";
            return line
                .child(div().px(px(tokens::SPACE_SM)).text_color(hsla(t.text_faint)).child(words));
        }
        let n = all.len();
        let parts = n.max(COLUMNS);
        let at = all.iter().position(|e| self.chat().effort.as_deref() == Some(e));
        // The stops stand in the middle of the columns above them.
        let middle = |i: usize| (i as f32 + 0.5) / n as f32;
        let ruler = picker.ruler.clone();
        let seek = |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
            let Some(picker) = this.picker() else { return };
            picker.line = EFFORTS;
            let ruler = picker.ruler.get();
            let n = this.efforts().len();
            let to = stop_at(f32::from(x - ruler.left()), f32::from(ruler.size.width), n);
            this.pick_effort(to, cx);
            cx.notify();
        };
        let rest = parts - n;
        let track = div()
            .id("pick-effort")
            .debug_selector(|| "pick-effort".into())
            .relative()
            .h(px(EFFORT))
            .flex_grow(n as f32)
            .flex_basis(px(0.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| seek(this, e.position.x, cx)),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    seek(this, e.position.x, cx);
                }
            }))
            .child(gpui::canvas(move |b, _, _| ruler.set(b), |_, _, _, _| {}).absolute().inset_0())
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(middle(0)))
                    .right(gpui::relative(middle(0)))
                    .top(px(14.0))
                    .h(px(super::marks::THICK))
                    .bg(hsla(t.border_active)),
            )
            .children(at.map(|at| {
                div()
                    .absolute()
                    .left(gpui::relative(middle(0)))
                    .w(gpui::relative(middle(at) - middle(0)))
                    .top(px(14.0))
                    .h(px(super::marks::THICK))
                    .bg(hsla(t.text))
            }))
            .children((0..n).map(|i| {
                let on = at.is_some_and(|at| i <= at);
                div()
                    .absolute()
                    .left(gpui::relative(middle(i)))
                    .ml(px(-1.0))
                    .top(px(11.0))
                    .w(px(2.0))
                    .h(px(8.0))
                    .bg(hsla(if on { t.text } else { t.border_active }))
            }))
            .children(at.map(|at| {
                div()
                    .absolute()
                    .left(gpui::relative(middle(at)))
                    .ml(px(-3.0))
                    .top(px(6.0))
                    .w(px(6.0))
                    .h(px(18.0))
                    .rounded(trunkr_ui::rpx(2.0))
                    .bg(hsla(t.accent))
            }))
            .children(all.iter().enumerate().map(|(i, effort)| {
                let short = if narrow && effort == "xhigh" {
                    "X-high".into()
                } else {
                    effort_words(effort)
                };
                div()
                    .absolute()
                    .left(gpui::relative(i as f32 / n as f32))
                    .w(gpui::relative(1.0 / n as f32))
                    .top(px(28.0))
                    .text_center()
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(px(16.0))
                    .text_color(hsla(if at == Some(i) { t.text } else { t.text_dim }))
                    .child(short)
            }));
        line.child(track)
            .when(rest > 0, |d| d.child(div().flex_grow(rest as f32).flex_basis(px(0.0))))
    }

    fn mode_line(
        &self,
        line: gpui::Div,
        picker: &Picker,
        narrow: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let chat = self.chat();
        let empty = COLUMNS.saturating_sub(chat.modes.len());
        let red = t.danger.readable_on(t.bg_elev);
        let cells: Vec<AnyElement> = chat
            .modes
            .iter()
            .enumerate()
            .map(|(i, mode)| {
                let on = chat.mode.as_deref() == Some(&mode.id);
                let asked = picker.full.as_deref() == Some(&mode.id);
                let says = Some(SharedString::from(mode.about.clone())).filter(|s| !s.is_empty());
                let id = mode.id.clone();
                self.cell(("pick-mode", i), on || asked, says, t, cx)
                    .when(mode.full, |d| {
                        d.text_color(hsla(red)).when(!narrow, |d| {
                            d.child(
                                icons::icon(icons::ALERT, 13.0).flex_none().text_color(hsla(red)),
                            )
                        })
                    })
                    .child(cut_text(("pick-mode-name", i), mode.name.clone()).min_w(px(0.0)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_mode(&id, false, cx)))
                    .into_any_element()
            })
            .collect();
        let column = || div().flex_1().flex_basis(px(0.0)).min_w(px(0.0));
        line.children(cells.into_iter().map(|cell| column().child(cell)))
            .children((0..empty).map(|_| column()))
    }

    /// The last line: what is pointed at, or what the next click does.
    fn picker_foot(
        &self,
        picker: &Picker,
        own: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let chat = self.chat();
        let full = picker.full.as_ref().and_then(|id| chat.modes.iter().find(|m| m.id == *id));
        let mode = chat.modes.iter().find(|m| chat.mode.as_deref() == Some(&m.id));
        let words: SharedString = match (own, full) {
            (false, _) => {
                let name = picker.look.name;
                format!("New chat. {name} reads the end of this one, which stays.").into()
            }
            (_, Some(full)) => full.about.clone().into(),
            _ => picker
                .says
                .clone()
                .unwrap_or_else(|| mode.map(|m| m.about.clone()).unwrap_or_default().into()),
        };
        let red = t.danger.readable_on(t.bg_elev);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(FOOT))
            .border_t_1()
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(if full.is_some() { red } else { t.text_dim }))
            .child(cut_text("pick-says", words).flex_1().min_w(px(0.0)))
            .when(!own, |d| {
                let name = picker.look.name;
                d.child(
                    Button::new("pick-start", format!("Start {name}"))
                        .variant(ButtonVariant::Primary)
                        .size(Size::Compact)
                        .on_press(cx.listener(|this, _, window, cx| this.start_other(window, cx))),
                )
            })
            .when_some(full.map(|f| f.id.clone()), |d, id| {
                d.child(
                    div()
                        .id("pick-full")
                        .debug_selector(|| "pick-full".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                        .border_1()
                        .border_color(hsla(red))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(t.danger.with_alpha(0.12))))
                        .child("Turn on")
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_mode(&id, true, cx))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_along_the_efforts_stops_at_the_nearest() {
        let at = |x| stop_at(x, 500.0, 5);
        assert_eq!(
            [at(-9.0), at(0.0), at(99.0), at(101.0), at(499.0), at(900.0)],
            [0, 0, 0, 1, 4, 4]
        );
        assert_eq!(stop_at(5.0, 0.0, 0), 0);
        assert_eq!(
            (effort_words("xhigh"), effort_words("low")),
            ("Extra high".into(), "Low".into())
        );
    }

    /// WHEN an older model is in use THEN its family shows that one, the others their newest.
    #[test]
    fn a_family_shows_the_model_in_use() {
        let family =
            |name: &str, models: &[usize]| Family { name: name.into(), models: models.into() };
        let all = [family("Opus", &[0, 3, 5]), family("Haiku", &[1])];
        assert_eq!(leads(&all, None), [0, 1]);
        assert_eq!(leads(&all, Some(5)), [5, 1]);
    }
}
