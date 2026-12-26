//! Tab order in a real gpui window (gpui's test platform): what cannot be used is no stop.

use gpui::{
    Context, FocusHandle, Focusable, TestAppContext, VisualTestContext, Window, div, prelude::*,
};
use trunkr_ui::{Button, Size};

struct Form {
    stops: [FocusHandle; 3],
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let [a, b, c] = &self.stops;
        trunkr_ui::tabbing(div().id("form"))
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
    cx.update(trunkr_ui::init);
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

/// What was disabled first is a stop once it can be used: a dialog's main button, which waits for
/// what the dialog looks up.
#[gpui::test]
fn tab_reaches_what_is_enabled_later(cx: &mut TestAppContext) {
    struct Later {
        start: FocusHandle,
        given: FocusHandle,
        ready: bool,
        used: Vec<&'static str>,
    }
    impl Render for Later {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let used = |name| cx.processor(move |this: &mut Self, (), _, _| this.used.push(name));
            let (given, own, switch) = (used("given"), used("own"), used("switch"));
            trunkr_ui::tabbing(div().id("later"))
                .size_full()
                .child(Button::new("start", "Start").focus_handle(&self.start))
                .child(
                    Button::new("given", "Given")
                        .focus_handle(&self.given)
                        .disabled(!self.ready)
                        .on_press(move |_, window, cx| given((), window, cx)),
                )
                .child(
                    Button::new("own", "Own")
                        .disabled(!self.ready)
                        .on_press(move |_, window, cx| own((), window, cx)),
                )
                .child(
                    trunkr_ui::Switch::new("switch", false)
                        .disabled(!self.ready)
                        .on_toggle(move |_, window, cx| switch((), window, cx)),
                )
        }
    }
    cx.update(trunkr_ui::init);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let [start, given] = [(); 2].map(|()| cx.focus_handle().tab_stop(true));
        Later { start, given, ready: false, used: Vec::new() }
    });
    cx.update(|window, cx| window.focus(&view.read(cx).start.clone(), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    assert!(cx.update(|window, cx| view.read(cx).start.is_focused(window)), "it is no stop yet");
    view.update(cx, |this, cx| {
        this.ready = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("tab enter tab enter tab enter");
    view.read_with(cx, |this, _| assert_eq!(this.used, ["given", "own", "switch"]));
}

/// The ring is always in sight: Tab scrolls to what it goes to, and comes round at the end without
/// leaving the part of the window it is in.
#[gpui::test]
fn tab_scrolls_to_what_has_the_keyboard_and_stays_in_its_part(cx: &mut TestAppContext) {
    struct Long {
        part: FocusHandle,
        outside: FocusHandle,
        scroll: gpui::ScrollHandle,
    }
    impl Render for Long {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = (0..12).map(|i| {
                let button = Button::new(("row", i as usize), "Row").size(Size::Compact);
                div().flex_none().h(gpui::px(40.0)).child(button)
            });
            let list = div().flex().flex_col().children(rows);
            let part = div().track_focus(&self.part).w(gpui::px(200.0)).h(gpui::px(120.0));
            let area = trunkr_ui::ScrollArea::new("long", &self.scroll).child(list);
            trunkr_ui::tabbing(div().id("window"))
                .size_full()
                .child(Button::new("outside", "Outside").focus_handle(&self.outside))
                .child(trunkr_ui::tabbing_in(part, "Part", &self.part).child(area))
        }
    }
    cx.update(trunkr_ui::init);
    let (view, cx) = cx.add_window_view(|window, cx| {
        window.activate_window();
        let outside = cx.focus_handle().tab_stop(true);
        Long { part: cx.focus_handle(), outside, scroll: Default::default() }
    });
    let at = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
        cx.update(|_, cx| f32::from(-view.read(cx).scroll.offset().y))
    };
    cx.update(|window, cx| window.focus(&view.read(cx).part.clone(), cx));
    cx.simulate_keystrokes("tab");
    assert_eq!(at(cx), 0.0);
    cx.simulate_keystrokes("shift-tab");
    let end = at(cx);
    assert!(end > 300.0, "the last row has the keyboard out of sight: {end}");
    cx.simulate_keystrokes("tab");
    assert_eq!(at(cx), 0.0, "back at the first row");
    assert!(!cx.update(|window, cx| view.read(cx).outside.is_focused(window)));
}

struct Fields {
    field: gpui::Entity<trunkr_ui::TextField>,
    area: gpui::Entity<trunkr_ui::TextArea>,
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
    cx.update(trunkr_ui::init);
    let (view, cx) = cx.add_window_view(|_, cx| Fields {
        field: cx.new(|cx| trunkr_ui::TextField::new(trunkr_ui::TextFieldOptions::default(), cx)),
        area: cx.new(|cx| trunkr_ui::TextArea::new(2, "zwei\nZeilen", cx)),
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
        trunkr_ui::tabbing(div().id("row")).size_full().child(
            trunkr_ui::Checkbox::new("chk", false)
                .title("Title")
                .info(trunkr_ui::info_tip("tip", "Explained").focus_handle(&self.tip))
                .on_toggle(move |_, _, _| toggles.set(toggles.get() + 1)),
        )
    }
}

/// Space on the ⓘ in a checkbox's row is the ⓘ's: it bubbles past the row, which must not toggle.
#[gpui::test]
fn space_on_a_checkboxs_info_does_not_toggle_it(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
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
        let t = *trunkr_ui::chrome(cx);
        let options = [("One", true), ("Two", false), ("Three", false)];
        trunkr_ui::tabbing(div().id("choices"))
            .size_full()
            .flex()
            .child(Button::new("start", "Start").size(Size::Compact).focus_handle(&self.start))
            .child(trunkr_ui::segmented("seg", &options, &t, move |i, _, _| picked.set(Some(i))))
    }
}

/// The unlock dialog's Passphrase / Recovery key is a segmented control: each choice a Tab stop
/// that Enter and Space press.
#[gpui::test]
fn a_segmented_choice_is_reached_by_tab_and_pressed_by_enter_or_space(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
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
