//! Tab order in a real gpui window (gpui's test platform): what cannot be used is no stop.

use gpui::{
    Context, FocusHandle, Focusable, TestAppContext, VisualTestContext, Window, div, prelude::*,
};
use manifold_ui::{Button, Size};

struct Form {
    stops: [FocusHandle; 3],
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let [a, b, c] = &self.stops;
        manifold_ui::tabbing(div().id("form"))
            .size_full()
            .flex()
            .child(Button::new("a", "A").size(Size::Compact).focus_handle(a))
            .child(Button::new("b", "B").size(Size::Compact).focus_handle(b).disabled(true))
            .child(Button::new("c", "C").size(Size::Compact).focus_handle(c))
    }
}

fn focused(form: &gpui::Entity<Form>, cx: &mut VisualTestContext) -> Option<usize> {
    cx.update(|window, cx| form.read(cx).stops.iter().position(|h| h.is_focused(window)))
}

#[gpui::test]
fn tab_skips_a_disabled_button(cx: &mut TestAppContext) {
    cx.update(manifold_ui::init);
    let (form, cx) = cx
        .add_window_view(|_, cx| Form { stops: [(); 3].map(|_| cx.focus_handle().tab_stop(true)) });
    cx.update(|window, cx| window.focus(&form.read(cx).stops[0].clone(), cx));
    cx.run_until_parked();
    assert_eq!(focused(&form, cx), Some(0));
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(&form, cx), Some(2), "Tab stopped on the disabled button");
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(focused(&form, cx), Some(0));
}

struct Fields {
    field: gpui::Entity<manifold_ui::TextField>,
    area: gpui::Entity<manifold_ui::TextArea>,
}

impl Render for Fields {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .child(div().w(gpui::px(200.0)).child(self.field.clone()))
            .child(div().w(gpui::px(200.0)).child(self.area.clone()))
    }
}

#[gpui::test]
fn a_click_on_a_fields_padding_focuses_it(cx: &mut TestAppContext) {
    cx.update(manifold_ui::init);
    let (view, cx) = cx.add_window_view(|_, cx| Fields {
        field: cx
            .new(|cx| manifold_ui::TextField::new(manifold_ui::TextFieldOptions::default(), cx)),
        area: cx.new(|cx| manifold_ui::TextArea::new(2, "zwei\nZeilen", cx)),
    });
    cx.run_until_parked();
    let field_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.read(cx).field.focus_handle(cx).is_focused(window))
    };
    let area_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.read(cx).area.focus_handle(cx).is_focused(window))
    };
    // The field is 34 px high with 10 px padding at the sides: x = 4 is padding, as a browser's
    // input takes it.
    cx.simulate_click(gpui::point(gpui::px(4.0), gpui::px(17.0)), gpui::Modifiers::none());
    assert!(field_focused(cx), "a click on the field's padding did nothing");
    // The text area below it: 9 px padding on top.
    cx.simulate_click(gpui::point(gpui::px(100.0), gpui::px(34.0 + 4.0)), gpui::Modifiers::none());
    assert!(area_focused(cx), "a click on the text area's padding did nothing");
}

struct Row {
    tip: FocusHandle,
    toggles: std::rc::Rc<std::cell::Cell<u32>>,
}

impl Render for Row {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let toggles = self.toggles.clone();
        manifold_ui::tabbing(div().id("row")).size_full().child(
            manifold_ui::Checkbox::new("chk", false)
                .title("Title")
                .info(manifold_ui::info_tip("tip", "Explained").focus_handle(&self.tip))
                .on_toggle(move |_, _, _| toggles.set(toggles.get() + 1)),
        )
    }
}

/// Space on the ⓘ in a checkbox's row is the ⓘ's: it bubbles past the row, which must not toggle.
#[gpui::test]
fn space_on_a_checkboxs_info_does_not_toggle_it(cx: &mut TestAppContext) {
    cx.update(manifold_ui::init);
    let toggles = std::rc::Rc::new(std::cell::Cell::new(0));
    let (view, cx) = cx.add_window_view({
        let toggles = toggles.clone();
        |_, cx| Row { tip: cx.focus_handle().tab_stop(true), toggles }
    });
    cx.update(|window, cx| window.focus(&view.read(cx).tip.clone(), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    assert_eq!(toggles.get(), 0, "Space on the ⓘ toggled the box");
    // The row and the ⓘ are the only stops: either way round is the row.
    cx.simulate_keystrokes("shift-tab space");
    assert_eq!(toggles.get(), 1, "Space on the row itself no longer toggles");
}

struct Choices {
    start: FocusHandle,
    picked: std::rc::Rc<std::cell::Cell<Option<usize>>>,
}

impl Render for Choices {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picked = self.picked.clone();
        let t = *manifold_ui::chrome(cx);
        let options = [("One", true), ("Two", false), ("Three", false)];
        manifold_ui::tabbing(div().id("choices"))
            .size_full()
            .flex()
            .child(Button::new("start", "Start").size(Size::Compact).focus_handle(&self.start))
            .child(manifold_ui::segmented("seg", &options, &t, move |i, _, _| picked.set(Some(i))))
    }
}

/// The unlock dialog's Passphrase / Recovery key is a segmented control: each choice a Tab stop
/// that Enter and Space press, as Electron's buttons.
#[gpui::test]
fn a_segmented_choice_is_reached_by_tab_and_pressed_by_enter_or_space(cx: &mut TestAppContext) {
    cx.update(manifold_ui::init);
    let picked = std::rc::Rc::new(std::cell::Cell::new(None));
    let (view, cx) = cx.add_window_view({
        let picked = picked.clone();
        |_, cx| Choices { start: cx.focus_handle().tab_stop(true), picked }
    });
    cx.update(|window, cx| window.focus(&view.read(cx).start.clone(), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("tab tab enter");
    assert_eq!(picked.get(), Some(1));
    cx.simulate_keystrokes("tab space");
    assert_eq!(picked.get(), Some(2));
}
