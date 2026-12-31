//! A select: the closed box and its open list, drawn in the floating menu's look. Typing jumps to
//! the matching entry (`trunkr_core::typeahead`), open or closed; one with a search
//! ([`Select::with_search`]) has a field over its list instead, which leaves the entries that hold
//! what is typed.

use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, Context, Div, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, KeyBinding, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    PathBuilder, Pixels, ScrollHandle, SharedString, Subscription, Window, actions, canvas,
    deferred, div, point, prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::typeahead::TypeAhead;

use crate::dialog::{NextStop, PrevStop};
use crate::overlay::mono_ms;
use crate::popup::{Place, Popup};
use crate::{
    FocusNext, FocusPrev, ScrollArea, Size, TextField, TextFieldEvent, TextFieldOptions, chrome,
    focus_ring, focus_visible, hsla, shadow, ui_font,
};

actions!(select, [Open, Up, Down, First, Last, PageUp, PageDown, Choose, Cancel]);

/// The key context of a focused select.
pub const CONTEXT: &str = "UiSelect";

/// Beside it while the search has the keyboard: a space, Home and End are the field's then.
const SEARCHING_CONTEXT: &str = "UiSelect UiSelectSearch";

/// How far PageUp and PageDown move in the open list.
const PAGE: isize = 10;

/// The most entries a list with a search draws: what lies further down is found by typing.
const FOUND: usize = 100;

pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let list = Some("UiSelect && !UiSelectSearch");
    vec![
        KeyBinding::new("enter", Choose, c),
        KeyBinding::new("space", Choose, list),
        KeyBinding::new("alt-down", Open, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("home", First, list),
        KeyBinding::new("end", Last, list),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("escape", Cancel, c),
    ]
}

/// `current` moved by `delta`, kept within `len` entries.
pub fn step(current: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    current.saturating_add_signed(delta).min(len - 1)
}

/// The character a key types for jumping in the list; `None` for keys with Ctrl, Alt or the
/// platform key, and for space (it opens the list).
pub fn typeahead_char(k: &Keystroke) -> Option<char> {
    let m = k.modifiers;
    if m.control || m.alt || m.platform {
        return None;
    }
    let mut chars = k.key_char.as_deref()?.chars();
    let c = chars.next()?;
    (chars.next().is_none() && !c.is_whitespace() && !c.is_control()).then_some(c)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectEvent {
    Changed(usize),
}

/// What stands under an entry of the open list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionLine {
    pub text: &'static str,
    /// In the warning colour: the entry has a price.
    pub warns: bool,
}

/// Draws the icon of an entry, 16 px at most.
pub type SelectLead = Rc<dyn Fn(&App) -> AnyElement>;

/// The field over an open list.
struct Search {
    field: Entity<TextField>,
    _events: Subscription,
}

pub struct Select {
    options: Vec<SharedString>,
    /// What stands before the names: none, or one for each.
    leads: Vec<SelectLead>,
    /// What stands behind an entry's name, each in its place.
    ends: Vec<Option<SharedString>>,
    /// The font family each name is written in, where it is not the app's own.
    fonts: Vec<Option<SharedString>>,
    /// What stands under each entry, for those that have a line.
    lines: Vec<OptionLine>,
    search: Option<Search>,
    selected: usize,
    /// While open: the entry under the keyboard or pointer.
    highlighted: usize,
    open: bool,
    size: Size,
    focus: FocusHandle,
    typeahead: TypeAhead,
    scroll: ScrollHandle,
    /// Where the closed box was drawn last frame: the list opens next to it.
    box_bounds: Bounds<Pixels>,
    /// The window's size when the list opened: a resize closes it.
    open_viewport: Option<gpui::Size<Pixels>>,
    /// Whether the window was in front at the last frame: going to the back closes the list.
    window_active: bool,
    opened: usize,
}

impl EventEmitter<SelectEvent> for Select {}

impl Select {
    pub fn new(
        size: Size,
        options: Vec<SharedString>,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let selected = selected.min(options.len().saturating_sub(1));
        Select {
            options,
            leads: Vec::new(),
            ends: Vec::new(),
            fonts: Vec::new(),
            lines: Vec::new(),
            search: None,
            selected,
            highlighted: selected,
            open: false,
            size,
            focus: cx.focus_handle().tab_stop(true),
            typeahead: TypeAhead::new(),
            scroll: ScrollHandle::new(),
            box_bounds: Bounds::default(),
            open_viewport: None,
            window_active: false,
            opened: 0,
        }
    }

    /// With an icon before each name, as a menu's rows have.
    pub fn with_leads(mut self, leads: Vec<SelectLead>) -> Self {
        self.leads = leads;
        self
    }

    /// With something behind the names ("Work \u{b7} 40% left"): it stays whole where a name is cut.
    pub fn with_ends(mut self, ends: Vec<Option<SharedString>>) -> Self {
        self.ends = ends;
        self
    }

    /// With each name in a font of its own: a list of fonts shows what they look like.
    pub fn with_fonts(mut self, fonts: Vec<Option<SharedString>>) -> Self {
        self.fonts = fonts;
        self
    }

    /// With a line under every entry of the open list.
    pub fn with_lines(mut self, lines: Vec<OptionLine>) -> Self {
        self.lines = lines;
        self
    }

    /// With a field over the open list that narrows it: for a list too long to look through.
    pub fn with_search(mut self, placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        let opts = TextFieldOptions {
            size: Size::Compact,
            placeholder: placeholder.into(),
            ..TextFieldOptions::default()
        };
        let field = cx.new(|cx| TextField::new(opts, cx));
        // Its Enter is `on_field_enter`'s.
        let events = cx.subscribe(&field, |this, _, event, cx| {
            if *event == TextFieldEvent::Changed {
                let first = this.shown(cx).first().copied();
                this.highlight(first.unwrap_or(this.selected), cx);
            }
        });
        self.search = Some(Search { field, _events: events });
        self
    }

    /// The entries the open list has, by their place among all of them.
    fn shown(&self, cx: &App) -> Vec<usize> {
        let typed = self.search.as_ref().map(|s| s.field.read(cx).text(cx).trim().to_lowercase());
        let typed = typed.unwrap_or_default();
        let holds = |i: &usize| self.options[*i].to_lowercase().contains(&typed);
        let all = 0..self.options.len();
        if typed.is_empty() { all.collect() } else { all.filter(holds).collect() }
    }

    fn search_focused(&self, window: &Window, cx: &App) -> bool {
        let field = self.search.as_ref().map(|s| s.field.focus_handle(cx));
        field.is_some_and(|field| field.is_focused(window))
    }

    /// The entry `i`.
    pub fn option(&self, i: usize) -> Option<&SharedString> {
        self.options.get(i)
    }

    /// Other entries, each in its font ([`Self::with_fonts`]), `selected` being the one it has: for a
    /// list that takes a while to know. One that is open stays so, with what is typed over it.
    pub fn set_options(
        &mut self,
        options: Vec<SharedString>,
        fonts: Vec<Option<SharedString>>,
        selected: usize,
        cx: &mut Context<Self>,
    ) {
        let under = self.options.get(self.highlighted).cloned();
        (self.options, self.fonts) = (options, fonts);
        self.selected = selected.min(self.options.len().saturating_sub(1));
        let shown = self.shown(cx);
        let same = shown.iter().find(|i| self.options.get(**i) == under.as_ref());
        let at = same.or(shown.first()).copied().unwrap_or(self.selected);
        self.highlight(at, cx);
    }

    /// Something new stands behind the names ([`Self::with_ends`]).
    pub fn set_ends(&mut self, ends: Vec<Option<SharedString>>, cx: &mut Context<Self>) {
        if ends != self.ends {
            self.ends = ends;
            cx.notify();
        }
    }

    /// Entry `i` by its name, which gives way to what stands behind it.
    fn entry(&self, id: impl Into<ElementId>, i: usize, cx: &App) -> Div {
        let lead = self.leads.get(i).map(|draw| draw(cx));
        let lead = lead.map(|lead| div().flex_none().mr(px(tokens::SPACE_SM)).child(lead));
        let name = crate::cut_text(id, self.options.get(i).cloned().unwrap_or_default());
        let font = self.fonts.get(i).cloned().flatten();
        let name = div().min_w(px(0.0)).when_some(font, |d, font| d.font_family(font)).child(name);
        let end = self.ends.get(i).cloned().flatten();
        let end = end.map(|end| div().flex_none().child(format!("\u{a0}\u{b7} {end}")));
        let row = div().min_w(px(0.0)).flex().items_center().whitespace_nowrap();
        row.children(lead).child(name).children(end)
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    fn change(&mut self, index: usize, cx: &mut Context<Self>) {
        if index != self.selected && index < self.options.len() {
            self.selected = index;
            cx.emit(SelectEvent::Changed(index));
        }
        cx.notify();
    }

    fn open_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.is_empty() {
            return;
        }
        self.open = true;
        self.opened += 1;
        if let Some(search) = &self.search {
            let field = search.field.clone();
            field.update(cx, |field, cx| field.set_text("", cx));
            window.focus(&field.focus_handle(cx), cx);
        }
        self.highlight(self.selected, cx);
    }

    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        // The field goes with the list.
        if self.search_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        self.highlighted = index;
        if let Some(at) = self.shown(cx).iter().position(|i| *i == index) {
            self.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.open {
            let mut shown = self.shown(cx);
            if self.search.is_some() {
                shown.truncate(FOUND);
            }
            let at = shown.iter().position(|i| *i == self.highlighted).unwrap_or(0);
            if let Some(next) = shown.get(step(at, delta, shown.len())) {
                self.highlight(*next, cx);
            }
        } else {
            // Closed, the arrows change the value at once, as in Chromium on Windows.
            self.change(step(self.selected, delta, self.options.len()), cx);
        }
    }

    fn on_open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.open_list(window, cx);
        }
    }

    fn on_up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(-1, cx);
    }

    fn on_down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(1, cx);
    }

    fn on_first(&mut self, _: &First, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(-(self.options.len() as isize), cx);
    }

    fn on_last(&mut self, _: &Last, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(self.options.len() as isize, cx);
    }

    fn on_page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(-PAGE, cx);
    }

    fn on_page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_by(PAGE, cx);
    }

    fn on_choose(&mut self, _: &Choose, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return self.open_list(window, cx);
        }
        let pick = self.highlighted;
        // Nothing holds what is typed: Enter picks nothing.
        if self.shown(cx).contains(&pick) {
            self.close_list(window, cx);
            self.change(pick, cx);
        }
    }

    /// The search passes its Enter on: it is the list's, not the default button's of a dialog around
    /// it.
    fn on_field_enter(
        &mut self,
        _: &crate::text_input::Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_choose(&Choose, window, cx);
    }

    /// Esc closes an open list and goes no further; with the list closed it passes on (to a
    /// dialog, for example).
    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close_list(window, cx);
        } else {
            cx.propagate();
        }
    }

    /// Tab leaves an open list from its box, wherever the search over it is drawn.
    fn leave_list<A>(&mut self, _: &A, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close_list(window, cx);
        }
        cx.propagate();
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_focused(window, cx) {
            return;
        }
        let Some(c) = typeahead_char(&e.keystroke) else { return };
        if let Some(field) = self.search.as_ref().map(|search| search.field.clone()) {
            // Closed: the search begins with it.
            self.open_list(window, cx);
            field.update(cx, |field, cx| field.set_text(&c.to_string(), cx));
            return cx.stop_propagation();
        }
        let labels: Vec<&str> = self.options.iter().map(|s| s.as_ref()).collect();
        let current = if self.open { self.highlighted } else { self.selected };
        if let Some(i) = self.typeahead.key(c, mono_ms(), &labels, Some(current)) {
            if self.open {
                self.highlight(i, cx);
            } else {
                self.change(i, cx);
            }
        }
        cx.stop_propagation();
    }

    fn box_mouse_down(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.open {
            self.close_list(window, cx);
        } else {
            self.open_list(window, cx);
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = *chrome(cx);
        let mut shown = self.shown(cx);
        let note = self.search.as_ref().and_then(|_| {
            let more = shown.len().saturating_sub(FOUND);
            shown.truncate(FOUND);
            match (shown.len(), more) {
                (0, _) => Some("Nothing found".to_owned()),
                (_, 0) => None,
                _ => Some(format!("{more} more: type to find them")),
            }
        });
        let rows: Vec<_> = shown
            .into_iter()
            .map(|i| {
                let current = i == self.selected;
                let line = self.lines.get(i).map(|line| {
                    let colour = if line.warns { t.warning } else { t.text_dim };
                    div()
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(colour))
                        .child(line.text)
                });
                let row = div()
                    .id(("option", i))
                    .min_h(px(tokens::MENU_ROW_H))
                    .py(px(tokens::MENU_ITEM_PAD_Y))
                    .px(px(tokens::MENU_ITEM_PAD_X))
                    .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .min_w(px(0.0))
                    .debug_selector(move || format!("select-option-{i}"))
                    .text_color(hsla(t.text))
                    .when(current, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                    .when(i == self.highlighted, |d| d.bg(hsla(t.hover_on(t.bg_elev))))
                    .cursor_pointer()
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.highlighted != i {
                            this.highlighted = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_list(window, cx);
                        this.change(i, cx);
                    }))
                    // A long one (an SSH host, a theme file) ends in "…" and shows whole on hover.
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(self.entry(("select-option-label", i), i, cx))
                            .children(line),
                    )
                    // Its room is every row's, so the list is as wide whichever is chosen.
                    .child(
                        crate::icons::icon(crate::icons::CHECK, 14.0)
                            .text_color(hsla(t.text))
                            .when(!current, |d| d.invisible()),
                    );
                div().flex_none().child(row)
            })
            .collect();
        let note = note.map(|note| {
            div()
                .py(px(tokens::MENU_ITEM_PAD_Y))
                .px(px(tokens::MENU_ITEM_PAD_X))
                .text_color(hsla(t.text_faint))
                .child(note)
        });
        let field = self
            .search
            .as_ref()
            .map(|search| div().flex_none().pb(px(tokens::MENU_PAD)).child(search.field.clone()));
        let box_bounds = self.box_bounds;
        let id = SharedString::from(format!("select-list-{}", self.opened));
        Popup::new(Place::Beside(box_bounds, 4.0)).child(
            div()
                .id(gpui::ElementId::Name(id.clone()))
                .flex()
                .flex_col()
                .min_w(box_bounds.size.width)
                .max_w(px(360.0))
                .max_h(px(if self.lines.is_empty() { 320.0 } else { 440.0 }))
                .p(px(tokens::MENU_PAD))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .rounded(crate::rpx(tokens::RADIUS_MD))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .occlude()
                .on_mouse_down_out(cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    // A click on the box itself toggles the list there.
                    if !box_bounds.contains(&e.position) {
                        this.close_list(window, cx);
                    }
                }))
                .children(field)
                .child(ScrollArea::new("select-scroll", &self.scroll).fit().children(rows))
                .children(note)
                .with_animation(
                    id,
                    crate::motion::animation(cx, tokens::FADE_MS, crate::motion::Curve::EASE_OUT),
                    |el, delta| el.opacity(delta),
                ),
        )
    }
}

impl Focusable for Select {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Select {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (h, radius, font, pad) = match self.size {
            Size::Regular => {
                (tokens::CTL_H, tokens::CTL_RADIUS, tokens::CTL_FONT, tokens::SPACE_MD)
            }
            Size::Compact => {
                (tokens::CTL_H_SM, tokens::CTL_RADIUS_SM, tokens::CTL_FONT_SM, tokens::SPACE_SM)
            }
        };
        let searching = self.search_focused(window, cx);
        let focused = searching || self.focus.is_focused(window);
        // Lose the focus, send the window to the back or resize it: lose the list. A window
        // that is not in front can still open one (a scripted run behind another window).
        let viewport = window.viewport_size();
        let active = window.is_window_active();
        let went_back = std::mem::replace(&mut self.window_active, active) && !active;
        if self.open {
            let opened_in = *self.open_viewport.get_or_insert(viewport);
            if !focused || went_back || opened_in != viewport {
                self.open = false;
            }
        }
        if !self.open {
            self.open_viewport = None;
            // Its field goes with the list, and the keyboard would go with that.
            if searching {
                window.focus(&self.focus, cx);
            }
        }
        let chevron = t.text_dim;
        let entity = cx.entity();
        div()
            .id("select")
            .key_context(if searching { SEARCHING_CONTEXT } else { CONTEXT })
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_first))
            .on_action(cx.listener(Self::on_last))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_choose))
            .on_action(cx.listener(Self::on_field_enter))
            .on_action(cx.listener(Self::on_cancel))
            .on_action(cx.listener(Self::leave_list::<NextStop>))
            .on_action(cx.listener(Self::leave_list::<PrevStop>))
            .on_action(cx.listener(Self::leave_list::<FocusNext>))
            .on_action(cx.listener(Self::leave_list::<FocusPrev>))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::box_mouse_down))
            .relative()
            .flex()
            .items_center()
            .h(px(h))
            .when(self.size == Size::Compact, |d| d.min_w(px(150.0)).max_w(px(240.0)))
            .when(self.size == Size::Regular, |d| d.w_full())
            .pl(px(pad))
            .pr(px(28.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(if focused { t.field_focus() } else { t.field_line() }))
            .rounded(crate::rpx(radius))
            .font_family(ui_font())
            .text_size(px(font))
            .text_color(hsla(t.text))
            .cursor_pointer()
            .when(focus_visible(&self.focus, window), |d| d.child(focus_ring(radius, 1.0, &t)))
            .child(self.entry("select-label", self.selected, cx).flex_1())
            .child(
                // `polyline 6 9 12 15 18 9` in 24 units, 12 px, 2.5 wide.
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let o = bounds.origin;
                        let mut path = PathBuilder::stroke(px(1.25));
                        path.move_to(o + point(px(3.0), px(4.5)));
                        path.line_to(o + point(px(6.0), px(7.5)));
                        path.line_to(o + point(px(9.0), px(4.5)));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, hsla(chevron));
                        }
                    },
                )
                .absolute()
                .right(px(8.0))
                .size(px(12.0)),
            )
            .child(
                // Remember where the box is, for the list to open next to it.
                canvas(
                    |_, _, _| (),
                    move |bounds, _, _, cx| {
                        entity.update(cx, |this, _| this.box_bounds = bounds);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .when(self.open, |d| {
                d.child(deferred(self.render_list(cx)).with_priority(crate::overlay::ABOVE_DIALOGS))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Select, step, typeahead_char};
    use crate::{OverlayHost, Size};
    use gpui::{
        AppContext, Context, ElementId, Entity, IntoElement, Keystroke, Point, Render,
        TestAppContext, VisualTestContext, Window, point, px, size,
    };

    /// A window with a select and the overlay layer, as a root view has them.
    struct Host {
        select: Entity<Select>,
        overlay: Entity<OverlayHost>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::window_root(self.select.clone(), &self.overlay)
        }
    }

    fn frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// The pointer at `at` for a tooltip's delay: whose tooltip is then up.
    fn hovered(
        at: Point<gpui::Pixels>,
        overlay: &Entity<OverlayHost>,
        cx: &mut VisualTestContext,
    ) -> Option<ElementId> {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay =
            std::time::Duration::from_millis(trunkr_core::timers::TooltipClock::DELAY_MS + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.update(|_, cx| overlay.read(cx).tip_owner().cloned())
    }

    /// #894: an option too long for the open list ends in "…" inside it and shows whole on
    /// hover; a short one shows no tooltip.
    #[gpui::test]
    fn a_long_option_is_cut_in_the_open_list_and_whole_on_hover(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let long = format!("deploy@{}.example.com", "very-long-host-name".repeat(8));
        let options = vec!["short".into(), long.into()];
        let (host, cx) = cx.add_window_view(|window, cx| {
            let overlay = OverlayHost::install(window, cx);
            let select = cx.new(|cx| Select::new(Size::Compact, options, 0, cx));
            Host { select, overlay }
        });
        cx.simulate_resize(size(px(900.0), px(600.0)));
        cx.update(|window, _| window.activate_window());
        frame(cx);
        let (select, overlay) = host.read_with(cx, |h, _| (h.select.clone(), h.overlay.clone()));
        // An open list needs the focus on its box, as a click gives it.
        cx.update(|window, cx| {
            let focus = select.read(cx).focus.clone();
            window.focus(&focus, cx);
            select.update(cx, |s, cx| s.open_list(window, cx));
        });
        frame(cx);
        frame(cx);
        let row = cx.debug_bounds("select-option-1").expect("the long option is drawn");
        assert!(row.size.width <= px(360.0), "wider than the list: {row:?}");
        let label = ElementId::NamedInteger("select-option-label".into(), 1);
        let at = point(row.left() + px(20.0), row.center().y);
        assert_eq!(hovered(at, &overlay, cx), Some(label), "not whole on hover");
        let short = cx.debug_bounds("select-option-0").expect("the short option is drawn");
        let at = point(short.left() + px(20.0), short.center().y);
        assert_eq!(hovered(at, &overlay, cx), None, "a whole option shows a tooltip");
    }

    /// What stands behind a name is whole however long the name is, in the box and in the list.
    #[gpui::test]
    fn a_long_name_gives_way_to_what_stands_behind_it(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let overlay = OverlayHost::install(window, cx);
            let long = "the-account-of-a-long-name-".repeat(6);
            let end = Some("full until 21:10".into());
            let select = cx.new(|cx| {
                Select::new(Size::Compact, vec![long.into()], 0, cx).with_ends(vec![end])
            });
            Host { select, overlay }
        });
        cx.simulate_resize(size(px(900.0), px(600.0)));
        let select = host.read_with(cx, |h, _| h.select.clone());
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&select.read(cx).focus.clone(), cx);
            select.update(cx, |s, cx| s.open_list(window, cx));
            window.record_painted_text(true);
        });
        frame(cx);
        frame(cx);
        let box_ = select.read_with(cx, |s, _| s.box_bounds);
        cx.update(|window, _| {
            let ends = window.painted_text().iter().filter(|line| line.text.contains("21:10"));
            let ends: Vec<_> = ends.map(|line| (line.text.to_string(), line.bounds)).collect();
            assert_eq!(ends.len(), 2, "{ends:?}");
            assert!(ends.iter().all(|(text, _)| text.ends_with("full until 21:10")), "{ends:?}");
            assert!(ends[0].1.right() < box_.right(), "{ends:?} beyond {box_:?}");
        });
    }

    /// Typing leaves the options that hold it, and Enter takes the marked one of those; with none
    /// left it takes nothing. Esc closes the list and nothing else.
    #[gpui::test]
    fn a_select_with_a_search_finds_its_options(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let overlay = OverlayHost::install(window, cx);
            let options = ["main", "origin/main", "fix/login", "fix/header"].map(Into::into);
            let select = cx.new(|cx| {
                Select::new(Size::Regular, options.into(), 0, cx).with_search("Search", cx)
            });
            Host { select, overlay }
        });
        cx.update(|window, _| window.activate_window());
        let select = host.read_with(cx, |h, _| h.select.clone());
        let focus = select.read_with(cx, |s, _| s.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        frame(cx);
        let state = |cx: &mut VisualTestContext| {
            frame(cx);
            select.read_with(cx, |s, cx| (s.open, s.selected, s.shown(cx)))
        };
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), (true, 0, vec![0, 1, 2, 3]));
        cx.simulate_input("FIX");
        assert_eq!(state(cx), (true, 0, vec![2, 3]));
        cx.simulate_keystrokes("down enter");
        assert_eq!(state(cx).1, 3);
        cx.update(|window, _| assert!(focus.is_focused(window), "the keyboard went with the list"));

        cx.simulate_keystrokes("enter");
        cx.simulate_input("nothing like it");
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), (true, 3, Vec::new()));
        cx.simulate_keystrokes("escape");
        assert!(!state(cx).0);
        cx.simulate_keystrokes("o");
        assert_eq!(state(cx), (true, 3, vec![1, 2]), "a letter begins the search");

        // Its entries come while it is open: what is typed stays, and finds the new ones.
        select.update(cx, |s, cx| {
            let options = ["main", "old", "new"].map(Into::into);
            s.set_options(options.into(), Vec::new(), 2, cx)
        });
        assert_eq!(state(cx), (true, 2, vec![1]));
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx).1, 1);
    }

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(step(0, -1, 5), 0);
        assert_eq!(step(0, 1, 5), 1);
        assert_eq!(step(3, 10, 5), 4);
        assert_eq!(step(4, -10, 5), 0);
        assert_eq!(step(0, 1, 0), 0);
    }

    #[test]
    fn letters_and_digits_jump_but_keys_with_ctrl_or_alt_do_not() {
        // As a key arrives: the platform (or `--keys`) fills in the character it types.
        let k = |s: &str| Keystroke::parse(s).unwrap().with_simulated_ime();
        assert_eq!(typeahead_char(&k("p")), Some('p'));
        assert_eq!(typeahead_char(&k("shift-p")), Some('P'));
        assert_eq!(typeahead_char(&k("5")), Some('5'));
        assert_eq!(typeahead_char(&k("ctrl-p")), None);
        assert_eq!(typeahead_char(&k("alt-p")), None);
        assert_eq!(typeahead_char(&k("enter")), None);
        // Space opens the list; it is no letter to jump to.
        assert_eq!(typeahead_char(&k("space")), None);
        // A platform event can carry a character with Ctrl held (AltGr is Ctrl+Alt on Windows).
        let ctrl_p = Keystroke {
            modifiers: gpui::Modifiers { control: true, ..Default::default() },
            key: "p".into(),
            key_char: Some("p".into()),
        };
        assert_eq!(typeahead_char(&ctrl_p), None);
    }
}
