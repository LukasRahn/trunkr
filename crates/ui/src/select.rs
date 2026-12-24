//! A select as in Electron's settings: the closed box (`#settings select`, `.tk-select`) and, new,
//! its open list drawn in the floating menu's look instead of the browser's dropdown. Typing jumps
//! to the matching entry (`manifold_core::typeahead`), open or closed.

use gpui::{
    AnimationExt, App, Bounds, Context, EventEmitter, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, PathBuilder, Pixels, ScrollHandle,
    SharedString, Window, actions, canvas, deferred, div, point, prelude::*, px,
};
use manifold_core::chrome::tokens;
use manifold_core::typeahead::TypeAhead;

use crate::overlay::mono_ms;
use crate::popup::{Place, Popup};
use crate::{ScrollArea, Size, chrome, focus_ring, hsla, shadow, ui_font};

actions!(select, [Open, Up, Down, First, Last, PageUp, PageDown, Choose, Cancel]);

/// The key context of a focused select.
pub const CONTEXT: &str = "UiSelect";

/// How far PageUp and PageDown move in the open list.
const PAGE: isize = 10;

pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("enter", Choose, c),
        KeyBinding::new("space", Choose, c),
        KeyBinding::new("alt-down", Open, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("home", First, c),
        KeyBinding::new("end", Last, c),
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

pub struct Select {
    options: Vec<SharedString>,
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
    /// The window's size when the list opened: a resize closes it, as Electron's dropdown.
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

    fn open_list(&mut self, cx: &mut Context<Self>) {
        if self.options.is_empty() {
            return;
        }
        self.open = true;
        self.opened += 1;
        self.highlighted = self.selected;
        self.scroll.scroll_to_item(self.highlighted);
        cx.notify();
    }

    fn close_list(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        self.highlighted = index;
        self.scroll.scroll_to_item(index);
        cx.notify();
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.options.len();
        if self.open {
            self.highlight(step(self.highlighted, delta, len), cx);
        } else {
            // Closed, the arrows change the value at once, as in Chromium on Windows.
            self.change(step(self.selected, delta, len), cx);
        }
    }

    fn on_open(&mut self, _: &Open, _: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.open_list(cx);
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

    fn on_choose(&mut self, _: &Choose, _: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            let pick = self.highlighted;
            self.close_list(cx);
            self.change(pick, cx);
        } else {
            self.open_list(cx);
        }
    }

    /// Esc closes an open list and goes no further; with the list closed it passes on (to a
    /// dialog, for example).
    fn on_cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close_list(cx);
        } else {
            cx.propagate();
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = typeahead_char(&e.keystroke) else { return };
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
            self.close_list(cx);
        } else {
            self.open_list(cx);
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = *chrome(cx);
        let rows = self.options.iter().enumerate().map(|(i, label)| {
            let current = i == self.selected;
            div()
                .id(("option", i))
                .py(px(tokens::MENU_ITEM_PAD_Y))
                .px(px(tokens::MENU_ITEM_PAD_X))
                .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
                .flex()
                .min_w(px(0.0))
                .debug_selector(move || format!("select-option-{i}"))
                .text_color(hsla(if current { t.accent } else { t.text }))
                .when(current, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                .when(i == self.highlighted, |d| d.bg(hsla(t.bg_active)))
                .cursor_pointer()
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.highlighted != i {
                        this.highlighted = i;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_list(cx);
                    this.change(i, cx);
                }))
                // A long one (an SSH host, a theme file) ends in "…" and shows whole on hover.
                .child(crate::cut_text(("select-option-label", i), label.clone()).flex_1())
        });
        let box_bounds = self.box_bounds;
        let id = SharedString::from(format!("select-list-{}", self.opened));
        Popup::new(Place::Beside(box_bounds, 4.0)).child(
            div()
                .id(gpui::ElementId::Name(id.clone()))
                .flex()
                .flex_col()
                .min_w(box_bounds.size.width)
                .max_w(px(360.0))
                .max_h(px(320.0))
                .p(px(tokens::MENU_PAD))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .rounded(crate::rpx(tokens::RADIUS_SM))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .occlude()
                .on_mouse_down_out(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    // A click on the box itself toggles the list there.
                    if !box_bounds.contains(&e.position) {
                        this.close_list(cx);
                    }
                }))
                .child(ScrollArea::new("select-scroll", &self.scroll).fit().children(rows))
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
        let (h, radius, font) = match self.size {
            Size::Regular => (tokens::CTL_H, tokens::CTL_RADIUS, tokens::CTL_FONT),
            Size::Compact => (tokens::CTL_H_SM, tokens::CTL_RADIUS_SM, tokens::CTL_FONT_SM),
        };
        let focused = self.focus.is_focused(window);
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
        }
        let label = self.options.get(self.selected).cloned().unwrap_or_default();
        let chevron = t.text_dim;
        let entity = cx.entity();
        div()
            .id("select")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_first))
            .on_action(cx.listener(Self::on_last))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_choose))
            .on_action(cx.listener(Self::on_cancel))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::box_mouse_down))
            .relative()
            .flex()
            .items_center()
            .h(px(h))
            .when(self.size == Size::Compact, |d| d.min_w(px(150.0)).max_w(px(240.0)))
            .when(self.size == Size::Regular, |d| d.w_full())
            .pl(px(10.0))
            .pr(px(28.0))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(if focused { t.accent } else { t.border_active }))
            .rounded(crate::rpx(radius))
            .font_family(ui_font())
            .text_size(px(font))
            .text_color(hsla(t.text))
            .cursor_pointer()
            .when(focused, |d| d.child(focus_ring(radius, 1.0, &t)))
            .child(crate::cut_text("select-label", label).flex_1())
            .child(
                // Electron's `--chevron`: `polyline 6 9 12 15 18 9` in 24 units, 12 px, 2.5 wide.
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
                .right(px(9.0))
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
            std::time::Duration::from_millis(manifold_core::timers::TooltipClock::DELAY_MS + 20);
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
            select.update(cx, |s, cx| s.open_list(cx));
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
