//! Text fields: one line (34 px; the settings' 30 px) and several lines (resizable in height). The
//! editing is `TextInput`; the box around it is drawn here.

use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, SharedString, Subscription,
    Window, canvas, div, point, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};

use crate::text_input::{TextFieldEvent, TextInput};
use crate::{Size, chrome, hsla, mono_font, ui_font};

/// How a new single-line field starts.
#[derive(Clone, Default)]
pub struct TextFieldOptions {
    pub size: Size,
    pub placeholder: SharedString,
    pub initial: SharedString,
    /// Password: shown as dots, never copied out.
    pub masked: bool,
}

/// What a single-line field looks like.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FieldLook {
    /// A form control on the raised ground, at its [`Size`]'s height.
    #[default]
    Control,
    /// A find bar's field: on the window's ground, 13 px, padding 6 px 8 px, radius 6.
    Find,
}

pub struct TextField {
    input: Entity<TextInput>,
    size: Size,
    look: FieldLook,
    invalid: bool,
    /// What it draws in instead of the window's chrome (#815).
    chrome: Option<ChromeTheme>,
    _subscription: Subscription,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub fn new(opts: TextFieldOptions, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, &opts.initial, cx);
            input.set_placeholder(opts.placeholder.clone(), cx);
            input.set_masked(opts.masked, cx);
            input
        });
        let subscription = cx.subscribe(&input, |_, _, event: &TextFieldEvent, cx| {
            cx.emit(event.clone());
            cx.notify();
        });
        TextField {
            input,
            size: opts.size,
            look: FieldLook::Control,
            invalid: false,
            chrome: None,
            _subscription: subscription,
        }
    }

    /// Draws the field and what is typed into it in `t`, not the window's chrome (#815: ssh's
    /// questions keep the base theme's colours, so no theme file hides what the user types).
    pub fn set_chrome(&mut self, t: ChromeTheme, cx: &mut Context<Self>) {
        self.chrome = Some(t);
        self.input.update(cx, |input, _| input.set_chrome(t));
    }

    /// The chrome given to it, if one was.
    pub fn given_chrome(&self) -> Option<ChromeTheme> {
        self.chrome
    }

    pub fn look(mut self, look: FieldLook) -> Self {
        self.look = look;
        self
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.set_text(text, cx));
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.select_all(cx));
    }

    /// What it says while it is empty.
    pub fn set_placeholder(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.set_placeholder(text, cx));
    }

    /// The red border of a value that does not validate (`input.invalid`).
    pub fn set_invalid(&mut self, invalid: bool, cx: &mut Context<Self>) {
        self.invalid = invalid;
        cx.notify();
    }

    /// The IME holds marked (not yet committed) text.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

/// The line round a field. It alone says which one has the keyboard: a focus ring besides would
/// show for every click, as typing is what a field is for.
fn field_line(t: &ChromeTheme, invalid: bool, focused: bool) -> Rgba {
    if invalid {
        t.danger
    } else if focused {
        t.field_focus()
    } else {
        t.field_line()
    }
}

/// The box around a field: fill, line, radius.
fn field_box(t: &ChromeTheme, radius: f32, invalid: bool, focused: bool) -> gpui::Div {
    div()
        .relative()
        .flex()
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(field_line(t, invalid, focused)))
        .rounded(crate::rpx(radius))
        .text_color(hsla(t.text))
        .when(focused, |d| d.child(crate::keys::keys_are_here()))
}

/// The compact field's box round a bare `input`, for a view that keeps the input itself.
pub fn input_box(input: &Entity<TextInput>, focused: bool, t: &ChromeTheme) -> gpui::Div {
    field_box(t, tokens::CTL_RADIUS_SM, false, focused)
        .h(px(tokens::CTL_H_SM))
        .items_center()
        .px(px(tokens::SPACE_SM))
        .font_family(ui_font())
        .text_size(px(tokens::CTL_FONT_SM))
        .line_height(relative(tokens::LINE_HEIGHT))
        .child(div().flex_1().min_w(px(0.0)).child(input.clone()))
}

impl TextField {
    /// A click on the padding around the text works as one on the text (the nearest place).
    fn padding_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.mouse_down(e, window, cx));
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let (h, radius, font, pad) = match self.size {
            Size::Regular => {
                (tokens::CTL_H, tokens::CTL_RADIUS, tokens::CTL_FONT, tokens::SPACE_MD)
            }
            Size::Compact => {
                (tokens::CTL_H_SM, tokens::CTL_RADIUS_SM, tokens::CTL_FONT_SM, tokens::SPACE_SM)
            }
        };
        let focused = self.input.read(cx).is_focused(window);
        if self.look == FieldLook::Find {
            return div()
                .flex()
                .bg(hsla(t.bg))
                .border_1()
                .border_color(hsla(field_line(&t, self.invalid, focused)))
                .rounded(crate::rpx(tokens::CTL_RADIUS_SM))
                .text_color(hsla(t.text))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::padding_down))
                .items_center()
                .py(px(6.0))
                .px(px(8.0))
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(relative(tokens::LINE_HEIGHT))
                .child(div().flex_1().min_w(px(0.0)).child(self.input.clone()));
        }
        field_box(&t, radius, self.invalid, focused)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::padding_down))
            .h(px(h))
            .items_center()
            .px(px(pad))
            .font_family(ui_font())
            .text_size(px(font))
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(div().flex_1().min_w(px(0.0)).child(self.input.clone()))
    }
}

/// The four text areas.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AreaLook {
    /// 13 px monospace, padding 8 px 12 px, the regular radius.
    #[default]
    Wizard,
    /// Settings' "Run on open": 12 px monospace at line height 1.5, padding 8 px, the compact
    /// radius, at least 72 px tall.
    Settings,
    /// A dialog's field grown to several lines (`textarea.prompt-input.ssh-opts`): the UI font at
    /// 14 px and line height 1.5, padding 8 px 12 px.
    Dialog,
    /// Prose in a side panel (a commit's message): the UI font at 13 px, padding 6 px 8 px, the
    /// compact radius.
    Panel,
}

/// What one look sets.
struct AreaMetrics {
    mono: bool,
    font: f32,
    line_height: f32,
    pad_y: f32,
    pad_x: f32,
    radius: f32,
    min_h: f32,
}

impl AreaLook {
    fn metrics(self) -> AreaMetrics {
        match self {
            // `line-height: normal`, which Chromium takes from Cascadia Code's own metrics.
            AreaLook::Wizard => AreaMetrics {
                mono: true,
                font: tokens::UI_FONT_SM,
                line_height: 1.17,
                pad_y: 8.0,
                pad_x: 12.0,
                radius: tokens::CTL_RADIUS,
                min_h: 0.0,
            },
            AreaLook::Settings => AreaMetrics {
                mono: true,
                font: tokens::UI_FONT_XS,
                line_height: 1.5,
                pad_y: 8.0,
                pad_x: 8.0,
                radius: tokens::CTL_RADIUS_SM,
                min_h: 72.0,
            },
            AreaLook::Dialog => AreaMetrics {
                mono: false,
                font: tokens::CTL_FONT,
                line_height: 1.5,
                pad_y: 8.0,
                pad_x: 12.0,
                radius: tokens::CTL_RADIUS,
                min_h: 0.0,
            },
            AreaLook::Panel => AreaMetrics {
                mono: false,
                font: tokens::UI_FONT_SM,
                line_height: tokens::LINE_HEIGHT,
                pad_y: 6.0,
                pad_x: 8.0,
                radius: tokens::CTL_RADIUS_SM,
                min_h: 0.0,
            },
        }
    }
}

/// A field for several lines: Enter starts a new line, long lines scroll sideways (or wrap,
/// [`TextArea::wraps`]), the height can be dragged at the bottom-right corner or goes by the text
/// ([`TextArea::grows`]).
pub struct TextArea {
    input: Entity<TextInput>,
    rows: usize,
    /// It is as tall as its text, from `rows` up to this many.
    most: Option<usize>,
    look: AreaLook,
    /// Set once the user dragged the grip; until then the height follows `rows`.
    height: Option<Pixels>,
    drag: Option<(Pixels, Pixels)>,
    _subscription: Subscription,
}

impl EventEmitter<TextFieldEvent> for TextArea {}

impl TextArea {
    pub fn new(rows: usize, initial: &str, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new(true, initial, cx));
        let subscription = cx.subscribe(&input, |_, _, event: &TextFieldEvent, cx| {
            cx.emit(event.clone());
            cx.notify();
        });
        TextArea {
            input,
            rows,
            most: None,
            look: AreaLook::default(),
            height: None,
            drag: None,
            _subscription: subscription,
        }
    }

    /// Long lines go on in the next row: a field for prose.
    pub fn wraps(self, cx: &mut Context<Self>) -> Self {
        self.input.update(cx, |i, _| i.set_wrap(true));
        self
    }

    /// As tall as its text, up to `most` rows; nothing to drag.
    pub fn grows(mut self, most: usize) -> Self {
        self.most = Some(most);
        self
    }

    /// The IME holds marked (not yet committed) text.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }

    pub fn is_wrapping(&self, cx: &App) -> bool {
        self.input.read(cx).wraps()
    }

    pub fn look(mut self, look: AreaLook) -> Self {
        self.look = look;
        self
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.set_text(text, cx));
    }

    pub fn set_placeholder(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.set_placeholder(text, cx));
    }

    fn padding_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.mouse_down(e, window, cx));
    }

    /// The rows it shows.
    fn shown_rows(&self, window: &Window, cx: &App) -> usize {
        self.most.map_or(self.rows, |most| {
            self.input.read(cx).row_count(window).clamp(self.rows, most.max(self.rows))
        })
    }

    /// `rows` lines and the padding and border around them, or at least the look's minimum.
    fn natural_height(&self, rows: usize) -> Pixels {
        let m = self.look.metrics();
        let rows = rows as f32 * m.font * m.line_height;
        px((rows + 2.0 * m.pad_y + 2.0).max(m.min_h))
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for TextArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let m = self.look.metrics();
        let rows = self.shown_rows(window, cx);
        let height = self.height.unwrap_or_else(|| self.natural_height(rows));
        let min = px((m.font * m.line_height + 2.0 * m.pad_y + 2.0).max(m.min_h));
        let entity = cx.entity();
        let grip = div()
            .id("grip")
            .absolute()
            .right(px(1.0))
            .bottom(px(1.0))
            .size(px(10.0))
            .cursor_ns_resize()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        // Two short diagonal strokes, the browser's resize grip.
                        let o = bounds.origin;
                        for (a, b) in [(9.0, 3.0), (9.0, 7.0)] {
                            let mut path = PathBuilder::stroke(px(1.0));
                            path.move_to(o + point(px(a), px(b)));
                            path.line_to(o + point(px(b), px(a)));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, hsla(t.text_faint));
                            }
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some((event.position.y, height));
                    cx.notify();
                }),
            );
        field_box(&t, m.radius, false, focused)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::padding_down))
            .h(height)
            .py(px(m.pad_y))
            .px(px(m.pad_x))
            .font_family(if m.mono { mono_font() } else { ui_font() })
            .text_size(px(m.font))
            .line_height(relative(m.line_height))
            .child(div().flex_1().min_w(px(0.0)).h_full().child(self.input.clone()))
            .when(self.most.is_none(), |d| d.child(grip))
            .when(self.most.is_some(), |d| {
                // Drawn in another width than last time, the text may take other rows.
                let this = cx.entity();
                let look = move |_: Bounds<Pixels>, _: (), window: &mut Window, cx: &mut App| {
                    if this.read(cx).shown_rows(window, cx) != rows {
                        window.on_next_frame(move |_, cx| this.update(cx, |_, cx| cx.notify()));
                    }
                };
                d.child(canvas(|_, _, _| (), look).absolute().size_0())
            })
            .when_some(self.drag, |d, (start_y, start_h)| {
                // While dragging, follow the pointer anywhere in the window.
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            let moving = entity.clone();
                            window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                                moving.update(cx, |this, cx| {
                                    let h = (start_h + (e.position.y - start_y)).max(min);
                                    this.height = Some(h);
                                    cx.notify();
                                });
                            });
                            let ending = entity.clone();
                            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                                ending.update(cx, |this, cx| {
                                    this.drag = None;
                                    cx.notify();
                                });
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::palette::ThemeId;

    /// A text area that grows is as tall as its text, no less than its rows and no more than its
    /// most.
    #[gpui::test]
    fn an_area_grows_with_its_text(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (area, cx) = cx.add_window_view(|_, cx| {
            TextArea::new(2, "one", cx).look(AreaLook::Panel).wraps(cx).grows(4)
        });
        cx.simulate_resize(gpui::size(px(200.0), px(400.0)));
        let mut rows = |text: &str| {
            area.update(cx, |area, cx| area.set_text(text, cx));
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                cx.run_until_parked();
            }
            cx.update(|window, cx| area.read(cx).shown_rows(window, cx))
        };
        assert_eq!(rows("one"), 2);
        assert_eq!(rows("one\ntwo\nthree"), 3);
        assert_eq!(rows("1\n2\n3\n4\n5\n6"), 4);
        assert_eq!(rows(&"a long line of words ".repeat(4)), 4, "it wraps");
        assert_eq!(rows(""), 2);
    }

    /// #815: a field given a chrome draws in it, its input (caret, selection) too.
    #[gpui::test]
    fn a_text_field_takes_a_given_chrome(cx: &mut gpui::TestAppContext) {
        let t = *ThemeId::Light.chrome();
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextFieldOptions::default(), cx);
            field.set_chrome(t, cx);
            field
        });
        cx.update(|cx| {
            let field = field.read(cx);
            assert_eq!(field.given_chrome(), Some(t));
            assert_eq!(field.input.read(cx).chrome, Some(t));
        });
    }
}
