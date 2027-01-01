//! The overlay layer in a real gpui window (gpui's test platform: no screen, real layout, hit
//! testing and key dispatch): what lies under a dialog, menu or open list gets no mouse, a
//! dialog's keys stay out of the window's bindings, a focused button keeps its Enter, a tooltip
//! goes with its element, an open menu has the keyboard.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, Context, Entity, EntityInputHandler, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, Keystroke, Modifiers, MouseButton, Pixels, Point, SharedString, TestAppContext,
    VisualTestContext, Window, actions, div, point, prelude::*, px,
};
use trunkr_core::chrome::Rgba;
use trunkr_core::motion::{Mode, Motion, Speed};
use trunkr_core::palette::ThemeId;
use trunkr_ui::{
    Align, Button, CardOptions, Choice, ChoiceKind, DialogOptions, GUARD, MenuFamily, MenuItem,
    OverlayHost, QUIET, Select, Size, SubmenuHandle, TextInput, Tile, confirm, info_tip,
    menu_anchor, motion, open_card, open_dialog, open_dropdown, open_dropdown_above, open_menu,
    open_work, window_root,
};

actions!(test_root, [CloseSomething]);

/// A window like the app's: content with its own key context and a binding, a button in the
/// top-left corner, a counter for right-clicks anywhere on the content.
struct Root {
    overlay: Entity<OverlayHost>,
    focus: FocusHandle,
    pressed: Rc<Cell<u32>>,
    right_clicks: Rc<Cell<u32>>,
    left_downs: Rc<Cell<u32>>,
    closed: Rc<Cell<u32>>,
    selects: Vec<Entity<Select>>,
}

impl Root {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let overlay = OverlayHost::install(window, cx);
        overlay.update(cx, |h, _| h.set_root_focus(focus.clone()));
        Root {
            overlay,
            focus,
            pressed: Rc::default(),
            right_clicks: Rc::default(),
            left_downs: Rc::default(),
            closed: Rc::default(),
            selects: Vec::new(),
        }
    }
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.pressed.clone();
        let right = self.right_clicks.clone();
        let left = self.left_downs.clone();
        let content =
            div()
                .key_context("TestRoot")
                .track_focus(&self.focus)
                .on_action(cx.listener(|this, _: &CloseSomething, _, _| {
                    this.closed.set(this.closed.get() + 1)
                }))
                .size_full()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Right, move |_, _, _| right.set(right.get() + 1))
                .on_mouse_down(MouseButton::Left, move |_, _, _| left.set(left.get() + 1))
                .child(
                    div().flex().child(
                        Button::new("under", "Under")
                            .on_press(move |_, _, _| pressed.set(pressed.get() + 1)),
                    ),
                )
                .children(self.selects.iter().map(|s| div().w(px(200.0)).child(s.clone())));
        window_root(content, &self.overlay)
    }
}

fn setup(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    cx.update(|cx| {
        trunkr_ui::init(cx);
        cx.bind_keys([KeyBinding::new("ctrl-w", CloseSomething, Some("TestRoot"))]);
    });
    let (root, vcx) = cx.add_window_view(Root::new);
    // In front, as the user's window is (an inactive window closes an open list).
    vcx.update(|window, _| window.activate_window());
    vcx.update(|window, cx| window.focus(&root.read(cx).focus.clone(), cx));
    frame(vcx);
    (root, vcx)
}

/// Draws a frame, as the platform does when the window asks for one.
fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn dialogs(root: &Entity<Root>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| root.read(cx).overlay.read(cx).dialog_count())
}

/// What had the focus went, and nothing has it yet: the next key and the next menu entry reach the
/// window all the same, not nowhere. Under an open dialog they still do nothing.
#[gpui::test]
fn a_key_or_an_entry_right_after_the_focus_went_is_not_lost(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let closed = |cx: &mut VisualTestContext| root.read_with(cx, |r, _| r.closed.take());
    let key = Keystroke::parse("ctrl-w").unwrap();
    // Drawn nowhere, as what a closed card gave the focus back to can be.
    let gone = cx.update(|_, cx| cx.focus_handle());
    let lose_and = |cx: &mut VisualTestContext, then: &dyn Fn(&mut Window, &mut App)| {
        cx.update(|window, cx| {
            window.focus(&gone, cx);
            then(window, cx);
        });
        cx.run_until_parked();
    };
    let act = |window: &mut Window, cx: &mut App| {
        window.dispatch_action(Box::new(CloseSomething), cx);
    };
    let press = |window: &mut Window, cx: &mut App| {
        window.dispatch_keystroke(key.clone(), cx);
    };
    lose_and(cx, &act);
    assert_eq!(closed(cx), 1, "the entry");
    lose_and(cx, &press);
    assert_eq!(closed(cx), 1, "the key");

    let card = cx.update(|window, cx| {
        let content = cx.new(|cx| Content { focus: cx.focus_handle(), pressed: Rc::default() });
        let opts = CardOptions {
            title: "Card".into(),
            focus: content.read(cx).focus.clone(),
            content: content.into(),
            width: 380.0,
            form: true,
            can_dismiss: None,
            close_button: false,
        };
        let card = open_card(window, cx, opts, |_, _| {}).unwrap();
        // It has the focus, and no frame was drawn with it yet.
        assert!(!window.is_action_available(&CloseSomething, cx));
        act(window, cx);
        card
    });
    frame(cx);
    assert_eq!((dialogs(&root, cx), closed(cx)), (1, 0), "behind one that just opened");
    lose_and(cx, &act);
    lose_and(cx, &press);
    assert_eq!(closed(cx), 0, "behind a dialog");
    // The card just went, and no frame was drawn since.
    lose_and(cx, &|window, cx| {
        card.close(window, cx);
        window.focus(&gone, cx);
        act(window, cx);
    });
    assert_eq!(closed(cx), 1, "right after a dialog");
}

/// The button "Under" sits in the window's top-left corner; a dialog's card is centred.
const UNDER: Point<Pixels> = Point { x: px(6.0), y: px(6.0) };

fn click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_click(at, Modifiers::none());
    frame(cx);
}

fn right_click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    frame(cx);
}

fn open_confirm(cx: &mut VisualTestContext, answer: Rc<RefCell<Vec<bool>>>) {
    cx.update(|window, cx| {
        confirm(window, cx, "Title", "Body", "Delete", "Cancel", move |yes, _, _| {
            answer.borrow_mut().push(yes)
        })
    });
    frame(cx);
}

/// #926: a guarded dialog takes no choice while the window is behind another app, nor right as
/// the window comes forward (the click that brings it there reaches the button under it). A click
/// after that answers it as before, and Esc closes one at once: a way out is never held back.
#[gpui::test]
fn a_guarded_dialog_takes_no_click_that_brings_the_window_forward(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    let open = |cx: &mut VisualTestContext, answer: Rc<RefCell<Vec<bool>>>| {
        cx.update(|window, cx| {
            let choices = vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Continue", ChoiceKind::Primary, true),
            ];
            let mut opts = DialogOptions::new("Continue connecting?", choices);
            opts.guarded = true;
            open_dialog(window, cx, opts, move |yes, _, _| answer.borrow_mut().push(yes));
        });
        frame(cx);
    };
    cx.deactivate_window();
    open(cx, answer.clone());
    // Up long enough, its fade-in done: only the window holds it back.
    std::thread::sleep(GUARD);
    frame(cx);
    let yes = cx.debug_bounds("button:dialog-choice-1").expect("Continue is drawn").center();
    click(cx, yes);
    assert!(answer.borrow().is_empty(), "answered behind another app");
    // Nor does a click beside it close it then: the question would be lost unseen.
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 1, "the backdrop closed it behind another app");
    assert!(answer.borrow().is_empty());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    click(cx, yes);
    assert!(answer.borrow().is_empty(), "answered by the click that brought the window forward");
    std::thread::sleep(GUARD);
    click(cx, yes);
    assert_eq!(*answer.borrow(), vec![true]);
    assert_eq!(dialogs(&root, cx), 0);
    open(cx, answer.clone());
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![true, false], "Esc was held back");
}

/// WHEN a question comes unbidden while the user types elsewhere THEN what they type, Enter and Tab
/// included, neither lands in its field nor answers it, until they pause; WHEN nobody types THEN its
/// field has the keyboard at once.
#[gpui::test]
fn a_question_takes_no_key_meant_for_something_else(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    let ask = |cx: &mut VisualTestContext| {
        let answer = answer.clone();
        let field = cx.update(|window, cx| {
            let field = cx.new(|cx| TextInput::new(false, "", cx));
            let choices = vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("OK", ChoiceKind::Primary, true),
            ];
            let mut opts = DialogOptions::new("Password", choices);
            opts.content = Some(field.clone().into());
            opts.focus_view = Some(field.focus_handle(cx));
            opts.focus = 1;
            opts.guarded = true;
            open_dialog(window, cx, opts, move |yes, _, _| answer.borrow_mut().push(yes));
            field
        });
        frame(cx);
        field
    };
    let text = |field: &Entity<TextInput>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| field.read(cx).text().to_string())
    };
    cx.simulate_input("gi");
    let field = ask(cx);
    // Up long enough for a click: only the typing holds it.
    std::thread::sleep(GUARD);
    for _ in 0..3 {
        cx.executor().advance_clock(QUIET / 2);
        cx.simulate_input("t push");
        cx.simulate_keystrokes("tab enter");
        frame(cx);
    }
    assert_eq!(text(&field, cx), "", "the password field caught it");
    assert!(answer.borrow().is_empty() && dialogs(&root, cx) == 1, "it was answered");
    cx.executor().advance_clock(QUIET);
    frame(cx);
    cx.simulate_input("secret");
    assert_eq!(text(&field, cx), "secret", "the field has no keyboard after a pause");
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![true]);
    cx.executor().advance_clock(QUIET);
    let field = ask(cx);
    cx.simulate_input("secret");
    assert_eq!(text(&field, cx), "secret", "nobody typed, and it waits");
}

#[gpui::test]
fn a_click_beside_a_dialog_closes_it_and_presses_nothing_under_it(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let pressed = root.read_with(cx, |r, _| r.pressed.clone());
    // The button is where the test thinks it is.
    click(cx, UNDER);
    assert_eq!(pressed.get(), 1);

    let answer = Rc::new(RefCell::new(Vec::new()));
    open_confirm(cx, answer.clone());
    assert_eq!(dialogs(&root, cx), 1);
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 0, "the backdrop dismisses");
    assert_eq!(*answer.borrow(), vec![false]);
    assert_eq!(pressed.get(), 1, "the button under the backdrop was pressed");
}

/// What was typed in a form is not gone by a click beside it: Esc, Cancel and the ✕ close it.
#[gpui::test]
fn a_click_beside_a_form_leaves_it_open(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let pressed = root.read_with(cx, |r, _| r.pressed.clone());
    let answer = Rc::new(RefCell::new(Vec::new()));
    let told = answer.clone();
    cx.update(|window, cx| {
        let opts = trunkr_ui::PromptOptions {
            title: "Name".into(),
            initial: "".into(),
            placeholder: "".into(),
            ok_label: "Save".into(),
            cancel_label: "Cancel".into(),
            validate: None,
        };
        trunkr_ui::prompt(window, cx, opts, move |name, _, _| told.borrow_mut().push(name));
    });
    frame(cx);
    cx.simulate_input("Typed");
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 1, "a click beside the form closed it");
    assert_eq!(pressed.get(), 0, "the button under the backdrop was pressed");
    // The keyboard is still in its field.
    cx.simulate_input(" on");
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![Some("Typed on".to_owned())]);

    cx.update(|window, cx| {
        let content = cx.new(|cx| Content { focus: cx.focus_handle(), pressed: Rc::default() });
        let opts = CardOptions {
            title: "Card".into(),
            focus: content.read(cx).focus.clone(),
            content: content.into(),
            width: 380.0,
            form: true,
            can_dismiss: None,
            close_button: false,
        };
        open_card(window, cx, opts, |_, _| {}).unwrap();
    });
    frame(cx);
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 1, "a click beside the card closed it");
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0);
}

#[gpui::test]
fn a_right_click_on_a_dialog_reaches_nothing_under_it(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let right = root.read_with(cx, |r, _| r.right_clicks.clone());
    right_click(cx, UNDER);
    assert_eq!(right.get(), 1);

    open_confirm(cx, Rc::default());
    let centre = cx.update(|window, _| {
        let size = window.viewport_size();
        point(size.width / 2.0, size.height / 2.0)
    });
    // On the backdrop and on the card: the terminal under it would paste.
    right_click(cx, UNDER);
    right_click(cx, centre);
    assert_eq!(right.get(), 1);
    assert_eq!(dialogs(&root, cx), 1, "a right-click does not dismiss");
}

#[gpui::test]
fn one_click_beside_stacked_dialogs_closes_only_the_top_one(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answers = Rc::new(RefCell::new(Vec::new()));
    open_confirm(cx, answers.clone());
    open_confirm(cx, answers.clone());
    assert_eq!(dialogs(&root, cx), 2);
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 1);
    click(cx, UNDER);
    assert_eq!(dialogs(&root, cx), 0);
    assert_eq!(*answers.borrow(), vec![false, false]);
}

#[gpui::test]
fn a_menu_takes_the_mouse_over_its_box(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let (right, left) = root.read_with(cx, |r, _| (r.right_clicks.clone(), r.left_downs.clone()));
    let chosen = Rc::new(Cell::new(0));
    let c = chosen.clone();
    let at = point(px(300.0), px(200.0));
    cx.update(|window, cx| {
        let items = vec![
            MenuItem::Head("Head".into()),
            MenuItem::item("Item", move |_, _| c.set(c.get() + 1)),
        ];
        open_menu(window, cx, MenuFamily::Context, at, items);
    });
    frame(cx);
    // On the menu's head line: not an entry, but the box.
    let on_head = point(at.x + px(20.0), at.y + px(8.0));
    right_click(cx, on_head);
    click(cx, on_head);
    assert_eq!(right.get(), 0, "a right-click on a menu pasted into what lies under it");
    assert_eq!(left.get(), 0);
    assert_eq!(chosen.get(), 0);
    assert!(cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open()));
}

/// Ends the whole test binary, saying `what` on stderr, if the test still runs after 20 s: gpui's
/// test platform draws a window again inside the same call for as long as each frame dirties it,
/// so frames that undo each other (a hover that flips) never return, and would hold the CI
/// runner. It stands down when dropped, at the test's end or its panic.
struct Watchdog(Arc<AtomicBool>);

impl Watchdog {
    fn start(what: &'static str) -> Watchdog {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Straight to stderr: the test's own output is captured until it ends.
            let _ = writeln!(std::io::stderr(), "{what}");
            std::process::exit(101);
        });
        Watchdog(done)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[gpui::test]
fn choosing_from_an_open_list_does_not_open_the_select_under_it(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let options: Vec<SharedString> =
        ["Alpha", "Beta", "Gamma", "Delta"].into_iter().map(Into::into).collect();
    let (upper, lower) = cx.update(|_, cx| {
        let upper = cx.new(|cx| Select::new(Size::Regular, options.clone(), 0, cx));
        let lower = cx.new(|cx| Select::new(Size::Regular, options.clone(), 0, cx));
        root.update(cx, |r, _| r.selects = vec![upper.clone(), lower.clone()]);
        (upper, lower)
    });
    frame(cx);
    // The button row is 34 px; the upper select starts below it, the lower one right after.
    let upper_box = point(px(20.0), px(34.0 + 17.0));
    click(cx, upper_box);
    assert!(cx.update(|_, cx| upper.read(cx).is_open()));
    // The list opens below the upper box, over the lower one.
    let over_lower = point(px(20.0), px(34.0 + 34.0 + 10.0));
    click(cx, over_lower);
    assert!(!cx.update(|_, cx| upper.read(cx).is_open()), "the click chose an entry");
    assert!(
        !cx.update(|_, cx| lower.read(cx).is_open()),
        "the click went through the list and opened the select under it"
    );
}

#[gpui::test]
fn the_window_keys_do_not_act_behind_a_dialog(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let closed = root.read_with(cx, |r, _| r.closed.clone());
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(closed.get(), 1);

    open_confirm(cx, Rc::default());
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(closed.get(), 1, "Ctrl+W reached the window behind the dialog");
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0);
    // The focus is back, and with it the window's keys.
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(closed.get(), 2);
}

/// A card its work closes while a dialog is open over it (a sign-in card under its two-factor
/// step) leaves that dialog the focus, and with it Esc.
#[gpui::test]
fn a_card_closed_under_a_dialog_leaves_it_the_keys(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let card = cx.update(|window, cx| {
        let content = cx.new(|cx| Content { focus: cx.focus_handle(), pressed: Rc::default() });
        let focus = content.read(cx).focus.clone();
        let opts = CardOptions {
            title: "Card".into(),
            content: AnyView::from(content),
            focus,
            width: 380.0,
            form: false,
            can_dismiss: None,
            close_button: false,
        };
        open_card(window, cx, opts, |_, _| {}).unwrap()
    });
    frame(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    open_confirm(cx, answer.clone());
    cx.update(|window, cx| card.close(window, cx));
    frame(cx);
    assert_eq!(dialogs(&root, cx), 1);
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![false], "Esc did not reach the dialog on top");
    assert_eq!(dialogs(&root, cx), 0);
}

/// A dialog's content: a button of its own.
struct Content {
    focus: FocusHandle,
    pressed: Rc<Cell<u32>>,
}

impl Render for Content {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.pressed.clone();
        div().mb(px(10.0)).child(
            Button::new("inner", "Inner")
                .focus_handle(&self.focus)
                .on_press(move |_, _, _| pressed.set(pressed.get() + 1)),
        )
    }
}

/// Content of a height, with no margin at its end.
struct Tall(f32);

impl Render for Tall {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().h(px(self.0))
    }
}

/// What is cut at the scroll area's edge keeps off the buttons under it; what fits ends where it
/// did.
#[gpui::test]
fn what_scrolls_in_a_dialog_ends_above_its_buttons(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    for (height, gap) in [(5000.0, trunkr_core::chrome::tokens::SPACE_MD), (40.0, 0.0)] {
        cx.update(|window, cx| {
            let choices = vec![Choice::new("Close", ChoiceKind::Primary, ())];
            let mut opts = DialogOptions::new("Title", choices);
            opts.content = Some(cx.new(|_| Tall(height)).into());
            open_dialog(window, cx, opts, |_, _, _| {});
        });
        for _ in 0..4 {
            frame(cx);
        }
        let content = cx.debug_bounds("dialog-content").unwrap();
        let button = cx.debug_bounds("button:dialog-choice-0").unwrap();
        // Content that fits brings the room for a focus ring with it, over its margin.
        let ring = if gap > 0.0 { 0.0 } else { content.size.height.as_f32() - height };
        let between = button.top() - content.bottom() + px(ring / 2.0);
        assert!((between - px(gap)).abs() < px(0.6), "{height}: {between:?} to the buttons");
        cx.simulate_keystrokes("escape");
        frame(cx);
    }
}

fn open_with_content(
    cx: &mut VisualTestContext,
    answer: Rc<RefCell<Vec<u8>>>,
    close_button: bool,
) -> Entity<Content> {
    let content = cx.update(|window, cx| {
        let content = cx.new(|cx| Content { focus: cx.focus_handle(), pressed: Rc::default() });
        let mut opts = DialogOptions::new(
            "Title",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, 0u8),
                Choice::new("Save", ChoiceKind::Primary, 1u8),
            ],
        );
        opts.content = Some(AnyView::from(content.clone()));
        opts.focus = 1;
        opts.close_button = close_button;
        opts.focus_view = Some(content.read(cx).focus.clone());
        open_dialog(window, cx, opts, move |v, _, _| answer.borrow_mut().push(v));
        content
    });
    frame(cx);
    content
}

#[gpui::test]
fn enter_on_a_button_in_a_dialog_presses_that_button(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    let content = open_with_content(cx, answer.clone(), false);
    let pressed = content.read_with(cx, |c, _| c.pressed.clone());
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!(pressed.get(), 1, "Enter did not press the focused button");
    assert_eq!(dialogs(&root, cx), 1, "Enter on a content button answered the dialog");
    assert!(answer.borrow().is_empty());
    cx.simulate_keystrokes("space");
    assert_eq!(pressed.get(), 2);
}

#[gpui::test]
fn enter_on_a_choice_takes_that_choice_and_on_the_close_button_dismisses(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    // Stops: Inner, Cancel, Save, ✕. Tab to Cancel, Enter: Cancel (not the default Save).
    open_with_content(cx, answer.clone(), true);
    cx.simulate_keystrokes("tab enter");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![0]);
    // Tab three times to the ✕, Enter: the dismissal (Cancel), not the default.
    open_with_content(cx, answer.clone(), true);
    cx.simulate_keystrokes("tab tab tab enter");
    frame(cx);
    assert_eq!(*answer.borrow(), vec![0, 0]);
    assert_eq!(dialogs(&root, cx), 0);
}

/// Tab and Shift+Tab stay in a card that has no button of its own: what is typed next must not go
/// into the window behind it. A list left open with its search closes, and the way goes on from its
/// box.
#[gpui::test]
fn tab_stays_in_a_card_without_buttons(cx: &mut TestAppContext) {
    struct Two {
        stops: [FocusHandle; 2],
        list: Entity<Select>,
    }
    impl Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let button = |id, focus| Button::new(id, id).focus_handle(focus).on_press(|_, _, _| {});
            div()
                .child(button("first", &self.stops[0]))
                .child(self.list.clone())
                .child(button("last", &self.stops[1]))
        }
    }
    let (_, cx) = setup(cx);
    let (first, list, last) = cx.update(|window, cx| {
        let options = ["Alpha", "Beta"].map(Into::into).to_vec();
        let list =
            cx.new(|cx| Select::new(Size::Regular, options, 0, cx).with_search("Search", cx));
        let [first, last] = [(); 2].map(|()| cx.focus_handle().tab_stop(true));
        let stops = [first.clone(), last.clone()];
        let content = cx.new(|_| Two { stops, list: list.clone() });
        let opts = CardOptions {
            title: "Card".into(),
            content: content.into(),
            focus: first.clone(),
            width: 380.0,
            form: false,
            can_dismiss: None,
            close_button: false,
        };
        open_card(window, cx, opts, |_, _| {}).unwrap();
        (first, list, last)
    });
    let boxed = list.read_with(cx, |list, cx| list.focus_handle(cx));
    frame(cx);
    for (keys, there) in [
        ("shift-tab", &last),
        ("shift-tab", &boxed),
        ("shift-tab", &first),
        ("shift-tab", &last),
        ("tab", &first),
        ("tab enter shift-tab", &first),
        ("tab enter tab", &last),
    ] {
        for key in keys.split(' ') {
            cx.simulate_keystrokes(key);
            frame(cx);
        }
        assert!(cx.update(|window, _| there.is_focused(window)), "{keys} went elsewhere");
        assert!(!list.read_with(cx, |list, _| list.is_open()), "{keys} left the list open");
    }
}

/// A dialog's content: an ⓘ.
struct TipContent {
    focus: FocusHandle,
}

impl Render for TipContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().child("Label").child(info_tip("tip", "Explained").focus_handle(&self.focus))
    }
}

#[gpui::test]
fn a_tooltip_goes_with_its_dialog(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    cx.update(|window, cx| {
        let content = cx.new(|cx| TipContent { focus: cx.focus_handle().tab_stop(true) });
        let mut opts = DialogOptions::new(
            "Title",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, 0u8),
                Choice::new("Save", ChoiceKind::Primary, 1u8),
            ],
        );
        opts.focus_view = Some(content.read(cx).focus.clone());
        opts.content = Some(AnyView::from(content));
        open_dialog(window, cx, opts, |_, _, _| {});
    });
    frame(cx);
    // Away and back by keyboard: the ⓘ has the keyboard focus, its tooltip shows at once.
    cx.simulate_keystrokes("tab shift-tab");
    frame(cx);
    frame(cx);
    let owner = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| root.read(cx).overlay.read(cx).tip_owner().cloned())
    };
    assert!(owner(cx).is_some(), "the tooltip did not show");
    // Esc closes the dialog before the ⓘ hears it.
    cx.simulate_keystrokes("escape");
    frame(cx);
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0);
    assert_eq!(owner(cx), None, "the tooltip outlived its dialog");
}

#[gpui::test]
fn a_prompt_checks_and_hands_back_the_trimmed_text(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let checked = Rc::new(RefCell::new(Vec::<String>::new()));
    let results = Rc::new(RefCell::new(Vec::<Option<String>>::new()));
    let open = |cx: &mut VisualTestContext, initial: &str| {
        let (checked, results) = (checked.clone(), results.clone());
        let initial = SharedString::from(initial.to_owned());
        cx.update(|window, cx| {
            let validate: trunkr_ui::CheckText = Rc::new(move |text: &str| {
                checked.borrow_mut().push(text.to_owned());
                if text.is_empty() { Err("A name is required".into()) } else { Ok(()) }
            });
            let opts = trunkr_ui::PromptOptions {
                title: "Name".into(),
                initial,
                placeholder: SharedString::default(),
                ok_label: "OK".into(),
                cancel_label: "Cancel".into(),
                validate: Some(validate),
            };
            trunkr_ui::prompt(window, cx, opts, move |text, _, _| results.borrow_mut().push(text));
        });
        frame(cx);
    };
    // The check and the result get the text trimmed.
    open(cx, "  hi  ");
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!(*checked.borrow(), vec!["hi".to_owned()]);
    assert_eq!(*results.borrow(), vec![Some("hi".to_owned())]);
    // Only spaces: nothing, so the check refuses and the prompt stays.
    open(cx, "   ");
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!(checked.borrow().last().map(String::as_str), Some(""));
    assert_eq!(dialogs(&root, cx), 1);
    assert_eq!(results.borrow().len(), 1);
}

#[gpui::test]
fn an_open_list_closes_when_the_window_resizes_or_loses_the_focus(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let options: Vec<SharedString> = ["Alpha", "Beta"].into_iter().map(Into::into).collect();
    let select = cx.update(|_, cx| {
        let select = cx.new(|cx| Select::new(Size::Regular, options, 0, cx));
        root.update(cx, |r, _| r.selects = vec![select.clone()]);
        select
    });
    frame(cx);
    let open = |cx: &mut VisualTestContext| cx.update(|_, cx| select.read(cx).is_open());
    let box_at = point(px(20.0), px(34.0 + 17.0));
    click(cx, box_at);
    assert!(open(cx));
    cx.simulate_resize(gpui::size(px(700.0), px(500.0)));
    frame(cx);
    assert!(!open(cx), "the list stayed open where the select was before the resize");

    click(cx, box_at);
    assert!(open(cx));
    cx.deactivate_window();
    frame(cx);
    assert!(!open(cx), "the list stayed open in an inactive window");
}

/// A dialog's content: a button that disables itself when pressed ("Import" while busy).
struct Busy {
    focus: FocusHandle,
    busy: Rc<Cell<bool>>,
}

impl Render for Busy {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy.clone();
        let this = cx.entity();
        div().mb(px(10.0)).child(
            Button::new("busy", "Import")
                .focus_handle(&self.focus)
                .disabled(self.busy.get())
                .on_press(move |_, _, cx| {
                    busy.set(true);
                    this.update(cx, |_, cx| cx.notify());
                }),
        )
    }
}

#[gpui::test]
fn a_button_that_disables_itself_keeps_the_dialogs_keys(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let busy = Rc::new(Cell::new(false));
    cx.update(|window, cx| {
        let content =
            cx.new(|cx| Busy { focus: cx.focus_handle().tab_stop(true), busy: busy.clone() });
        let mut opts = DialogOptions::new(
            "Title",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, 0u8),
                Choice::new("Save", ChoiceKind::Primary, 1u8),
            ],
        );
        opts.focus_view = Some(content.read(cx).focus.clone());
        opts.content = Some(AnyView::from(content));
        open_dialog(window, cx, opts, |_, _, _| {});
    });
    frame(cx);
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert!(busy.get());
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0, "Esc did nothing once the focused button was disabled");
}

/// "Change…" goes with the press on it, and Esc still closes the dialog.
#[gpui::test]
fn a_button_that_goes_leaves_the_dialog_its_keys(cx: &mut TestAppContext) {
    struct Change(FocusHandle, Rc<Cell<bool>>);
    impl Render for Change {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (open, this) = (self.1.clone(), cx.entity());
            let change = Button::new("change", "Change").focus_handle(&self.0);
            let change = change.on_press(move |_, _, cx| {
                open.set(true);
                this.update(cx, |_, cx| cx.notify());
            });
            div().children((!self.1.get()).then_some(change)).child("All projects")
        }
    }
    let (root, cx) = setup(cx);
    let open = Rc::new(Cell::new(false));
    cx.update(|window, cx| {
        let content = cx.new(|cx| Change(cx.focus_handle().tab_stop(true), open.clone()));
        let choices = vec![
            Choice::new("Cancel", ChoiceKind::Normal, 0u8),
            Choice::new("Install", ChoiceKind::Primary, 1u8),
        ];
        let mut opts = DialogOptions::new("Title", choices);
        opts.focus_view = Some(content.read(cx).0.clone());
        opts.content = Some(AnyView::from(content));
        open_dialog(window, cx, opts, |_, _, _| {});
    });
    frame(cx);
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert!(open.get());
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0, "Esc went with the button");
}

/// The dialog that asks stays until what it asks for is done: nothing closes it while it works, a
/// failure is said in it with the keyboard back at its start, and only the end closes it.
#[gpui::test]
fn a_dialog_stays_until_its_work_succeeded(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let field = cx.update(|_, cx| cx.new(|cx| TextInput::new(false, "wrong", cx)));
    let (tries, given_up) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
    let (tried, gave_up, first) = (tries.clone(), given_up.clone(), field.clone());
    let handle = cx.update(|window, cx| {
        let choices = vec![
            Choice::new("Cancel", ChoiceKind::Normal, false),
            Choice::new("Sign in", ChoiceKind::Primary, true),
        ];
        let mut opts = DialogOptions::new("Password", choices);
        opts.focus = 1;
        opts.focus_view = Some(first.focus_handle(cx));
        opts.content = Some(first.into());
        let work = move |_, card: trunkr_ui::CardHandle, _: &mut Window, cx: &mut gpui::App| {
            tried.set(tried.get() + 1);
            card.working("Checking\u{2026}", cx);
        };
        open_work(window, cx, opts, work, move |_, _| gave_up.set(true)).expect("it opens")
    });
    frame(cx);
    let problem = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| root.read(cx).overlay.read(cx).top_dialog_problem(cx).map(str::to_owned))
    };
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!((tries.get(), dialogs(&root, cx)), (1, 1), "it closed before it was done");
    // While it works neither a second Enter nor Esc does anything.
    cx.simulate_keystrokes("enter escape");
    frame(cx);
    assert_eq!((tries.get(), dialogs(&root, cx), given_up.get()), (1, 1, false));
    cx.update(|window, cx| handle.fail("Wrong password", window, cx));
    frame(cx);
    assert_eq!(problem(cx).as_deref(), Some("Wrong password"));
    let typing = cx.update(|window, cx| field.focus_handle(cx).is_focused(window));
    assert!(typing, "the keyboard is not back where the next try begins");
    // The next try takes the old reason away.
    cx.simulate_keystrokes("enter");
    frame(cx);
    assert_eq!((tries.get(), problem(cx)), (2, None));
    cx.update(|window, cx| handle.close(window, cx));
    frame(cx);
    assert_eq!((dialogs(&root, cx), given_up.get()), (0, false));
}

#[gpui::test]
fn a_flash_hangs_under_the_press_or_after_a_key_under_the_dialog_or_the_home(
    cx: &mut TestAppContext,
) {
    let (root, cx) = setup(cx);
    let said = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| trunkr_ui::flash(window, cx, "Copied"));
        frame(cx);
        bounds(cx, "flash").origin
    };
    // Untouched yet, and no home: under the title bar, from its middle.
    let middle = cx.update(|window, _| window.viewport_size().width / 2.0);
    assert_eq!(said(cx), point(middle, px(8.0)));

    let home = gpui::Bounds::new(point(px(200.0), px(40.0)), gpui::size(px(300.0), px(30.0)));
    root.update(cx, |r, cx| r.overlay.update(cx, |h, _| h.set_home(move || Some(home))));
    assert_eq!(said(cx), point(px(200.0), px(76.0)), "not under the home");

    let press = point(px(320.0), px(200.0));
    click(cx, press);
    let beside = said(cx);
    assert_eq!(beside.x, press.x);
    assert!(beside.y > press.y && beside.y < press.y + px(30.0), "{beside:?}");
    cx.simulate_modifiers_change(Modifiers::control());
    cx.simulate_modifiers_change(Modifiers::none());
    assert_eq!(said(cx), beside, "Ctrl let go moved it");

    cx.simulate_keystrokes("a");
    assert_eq!(said(cx), point(px(200.0), px(76.0)), "a key, yet not under the home");
    let by = gpui::Bounds::new(point(px(20.0), px(90.0)), gpui::size(px(80.0), px(24.0)));
    cx.update(|window, cx| trunkr_ui::flash_by(window, cx, by, Ok::<_, String>("Committed")));
    frame(cx);
    assert_eq!(bounds(cx, "flash").origin, point(px(20.0), px(120.0)), "not under its control");
    open_confirm(cx, Rc::default());
    cx.simulate_keystrokes("tab");
    let dialog = said(cx);
    assert!(dialog.y > px(76.0) && dialog.x != px(200.0), "not under the dialog: {dialog:?}");
    cx.simulate_keystrokes("escape");
    assert_eq!(said(cx), point(px(200.0), px(76.0)), "still under the closed dialog");
}

#[gpui::test]
fn a_flash_lets_the_mouse_through_and_a_refusal_carries_a_dot(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let right = root.read_with(cx, |r, _| r.right_clicks.clone());
    cx.update(|window, cx| trunkr_ui::flash_refused(window, cx, "That pane is closed"));
    frame(cx);
    assert!(cx.debug_bounds("flash-dot").is_some(), "a refusal looks like a success");
    let at = bounds(cx, "flash").center();
    right_click(cx, at);
    assert_eq!(right.get(), 1, "the flash ate a right-click");
    cx.update(|window, cx| trunkr_ui::flash_result(window, cx, Ok::<_, String>("Queued")));
    frame(cx);
    assert!(cx.debug_bounds("flash-dot").is_none(), "a success carries the refusal's dot");
    let said = root.read_with(cx, |r, cx| r.overlay.read(cx).last_flash());
    assert_eq!(said.as_deref(), Some("Queued"), "one flash replaces the other");
}

#[gpui::test]
fn a_list_opens_in_a_window_that_is_not_in_front(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let options: Vec<SharedString> = ["Alpha", "Beta"].into_iter().map(Into::into).collect();
    let select = cx.update(|_, cx| {
        let select = cx.new(|cx| Select::new(Size::Regular, options, 0, cx));
        root.update(cx, |r, _| r.selects = vec![select.clone()]);
        select
    });
    frame(cx);
    cx.deactivate_window();
    frame(cx);
    cx.update(|window, cx| window.focus(&select.focus_handle(cx), cx));
    cx.simulate_keystrokes("space");
    frame(cx);
    assert!(cx.update(|_, cx| select.read(cx).is_open()), "a scripted run behind another window");
}

/// A dialog's content: two buttons of its own.
struct TwoButtons {
    focus: [FocusHandle; 2],
}

impl Render for TwoButtons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .mb(px(10.0))
            .child(Button::new("one", "One").focus_handle(&self.focus[0]))
            .child(Button::new("two", "Two").focus_handle(&self.focus[1]))
    }
}

#[gpui::test]
fn tab_in_a_dialog_walks_every_control_and_stays_inside(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let content = cx.update(|window, cx| {
        let content = cx.new(|cx| TwoButtons {
            focus: [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)],
        });
        let mut opts = DialogOptions::new(
            "Title",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, 0u8),
                Choice::new("Save", ChoiceKind::Primary, 1u8),
            ],
        );
        opts.focus_view = Some(content.read(cx).focus[0].clone());
        opts.content = Some(AnyView::from(content.clone()));
        opts.close_button = true;
        open_dialog(window, cx, opts, |_, _, _| {});
        content
    });
    frame(cx);
    let on = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let c = content.read(cx);
            (0..2).find(|&i| c.focus[i].is_focused(window))
        })
    };
    assert_eq!(on(cx), Some(0));
    cx.simulate_keystrokes("tab");
    assert_eq!(on(cx), Some(1), "Tab did not reach the second control of the content");
    // Cancel, Save, ✕, then round to the first control again; never the window behind.
    cx.simulate_keystrokes("tab tab tab tab");
    assert_eq!(on(cx), Some(0), "Tab left the dialog or did not come round");
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(on(cx), None);
    cx.simulate_keystrokes("tab");
    assert_eq!(on(cx), Some(0), "Shift+Tab from the first control did not go to the last");
    assert_eq!(dialogs(&root, cx), 1);
    let under_focused = cx.update(|window, cx| root.read(cx).focus.is_focused(window));
    assert!(!under_focused);
}

/// A dialog's content: one select.
struct SelectContent {
    select: Entity<Select>,
}

impl Render for SelectContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(200.0)).child(self.select.clone())
    }
}

#[gpui::test]
fn esc_on_a_select_closes_its_list_and_then_the_dialog(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let answer = Rc::new(RefCell::new(Vec::new()));
    let select = cx.update(|window, cx| {
        let select = cx.new(|cx| Select::new(Size::Regular, vec!["a".into(), "b".into()], 0, cx));
        let content = cx.new(|_| SelectContent { select: select.clone() });
        let mut opts = DialogOptions::new(
            "Title",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, 0u8),
                Choice::new("Save", ChoiceKind::Primary, 1u8),
            ],
        );
        opts.content = Some(AnyView::from(content));
        opts.focus_view = Some(select.focus_handle(cx));
        let answer = answer.clone();
        open_dialog(window, cx, opts, move |v, _, _| answer.borrow_mut().push(v));
        select
    });
    frame(cx);
    cx.simulate_keystrokes("space");
    frame(cx);
    assert!(cx.update(|_, cx| select.read(cx).is_open()), "Space did not open the list");
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert!(!cx.update(|_, cx| select.read(cx).is_open()));
    assert_eq!(dialogs(&root, cx), 1, "the first Esc closed the dialog along with the list");
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0, "Esc on the closed select did not dismiss the dialog");
    assert_eq!(*answer.borrow(), vec![0]);
}

actions!(test_ime, [AroundField]);

/// A field in something that takes its keys, as a picker or a dialog takes them.
struct Around {
    input: Entity<TextInput>,
    took: Rc<Cell<u32>>,
}

impl Render for Around {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let took = self.took.clone();
        div()
            .key_context("TestAround")
            .on_action(cx.listener(move |_, _: &AroundField, _, _| took.set(took.get() + 1)))
            .size_full()
            .child(self.input.clone())
    }
}

/// While the IME composes, its keys (Esc drops the candidate, the others pick one) go nowhere
/// else; once it is done they reach what is around the field again (#261).
#[gpui::test]
fn an_ime_keeps_its_keys_from_what_is_around_the_field(cx: &mut TestAppContext) {
    const KEYS: [&str; 5] = ["escape", "up", "down", "pageup", "pagedown"];
    cx.update(|cx| {
        trunkr_ui::init(cx);
        let around = Some("TestAround");
        cx.bind_keys(KEYS.map(|key| KeyBinding::new(key, AroundField, around)));
    });
    let took = Rc::new(Cell::new(0));
    let counted = took.clone();
    let (view, cx) = cx.add_window_view(move |_, cx| Around {
        input: cx.new(|cx| TextInput::new(false, "", cx)),
        took: counted,
    });
    cx.update(|window, _| window.activate_window());
    cx.update(|window, cx| {
        let focus = view.read(cx).input.focus_handle(cx);
        window.focus(&focus, cx);
    });
    frame(cx);
    let input = cx.update(|_, cx| view.read(cx).input.clone());
    input.update_in(cx, |input, window, cx| {
        input.replace_and_mark_text_in_range(None, "\u{304b}", None, window, cx)
    });
    for key in KEYS {
        cx.simulate_keystrokes(key);
    }
    assert_eq!(took.get(), 0, "a key the IME holds went past the field");
    assert!(input.read_with(cx, |input, _| input.is_composing()), "the composition went");
    input.update_in(cx, |input, window, cx| input.unmark_text(window, cx));
    for key in KEYS {
        cx.simulate_keystrokes(key);
    }
    assert_eq!(took.get(), KEYS.len() as u32);
}

/// Fields side by side.
struct Fields(Vec<Entity<TextInput>>);

impl Render for Fields {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.iter().cloned())
    }
}

/// `count` fields in a window, the first one focused and composing.
fn composing(
    count: usize,
    multiline: bool,
    cx: &mut TestAppContext,
) -> (Vec<Entity<TextInput>>, &mut VisualTestContext) {
    cx.update(trunkr_ui::init);
    let (root, cx) = cx.add_window_view(|_, cx| {
        let field = |cx: &mut Context<Fields>| cx.new(|cx| TextInput::new(multiline, "", cx));
        Fields((0..count).map(|_| field(cx)).collect())
    });
    let fields = root.read_with(cx, |root, _| root.0.clone());
    cx.update(|window, _| window.activate_window());
    cx.update(|window, cx| window.focus(&fields[0].focus_handle(cx), cx));
    frame(cx);
    fields[0].update_in(cx, |input, window, cx| {
        input.replace_and_mark_text_in_range(None, "\u{304b}", None, window, cx)
    });
    frame(cx);
    (fields, cx)
}

/// An Enter that takes a candidate breaks no line in a text area (#261).
#[gpui::test]
fn enter_in_a_text_area_leaves_a_composition_alone(cx: &mut TestAppContext) {
    let (fields, cx) = composing(1, true, cx);
    cx.simulate_keystrokes("enter");
    fields[0].read_with(cx, |input, _| assert_eq!(input.text().as_ref(), "\u{304b}"));
    fields[0].update_in(cx, |input, window, cx| input.unmark_text(window, cx));
    cx.simulate_keystrokes("enter");
    fields[0].read_with(cx, |input, _| assert_eq!(input.text().as_ref(), "\u{304b}\n"));
}

/// Enter pressed, or repeated while it is `held`.
fn enter(held: bool, cx: &mut VisualTestContext) {
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
        is_held: held,
        prefer_character_input: false,
    });
    frame(cx);
}

/// An Enter held down breaks lines in the text it was pressed in, and none in one it opened.
#[gpui::test]
fn a_held_enter_goes_on_only_in_the_text_it_began_in(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
    let (root, cx) = cx.add_window_view(|_, cx| {
        Fields((0..2).map(|_| cx.new(|cx| TextInput::new(true, "", cx))).collect())
    });
    let fields = root.read_with(cx, |root, _| root.0.clone());
    let focus = |field: usize, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.focus(&fields[field].focus_handle(cx), cx));
        frame(cx);
    };
    let lines = |field: usize, cx: &mut VisualTestContext| {
        fields[field].read_with(cx, |input, _| input.text().matches('\n').count())
    };
    cx.update(|window, _| window.activate_window());
    focus(0, cx);
    [false, true, true].into_iter().for_each(|held| enter(held, cx));
    assert_eq!(lines(0, cx), 3);
    focus(1, cx);
    enter(true, cx);
    assert_eq!(lines(1, cx), 0, "a line break from a key pressed elsewhere");
    enter(false, cx);
    assert_eq!(lines(1, cx), 1);
}

/// Nor does it choose from a menu it opened.
#[gpui::test]
fn a_held_enter_chooses_nothing_in_the_menu_it_opened(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let chosen = Rc::new(Cell::new(0));
    let count = chosen.clone();
    enter(false, cx);
    open_at(cx, UNDER, vec![MenuItem::item("First", move |_, _| count.set(count.get() + 1))]);
    enter(true, cx);
    assert_eq!(chosen.get(), 0);
    assert!(cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open()), "it closed");
    enter(false, cx);
    assert_eq!(chosen.get(), 1);
}

/// Moving on from a field mid-composition leaves text there, not a mark that would hold its keys
/// with no IME behind it (#261).
#[gpui::test]
fn a_composition_left_behind_turns_into_text(cx: &mut TestAppContext) {
    let (fields, cx) = composing(2, false, cx);
    assert!(fields[0].read_with(cx, |input, _| input.is_composing()), "lost while focused");
    cx.update(|window, cx| window.focus(&fields[1].focus_handle(cx), cx));
    frame(cx);
    fields[0].read_with(cx, |input, _| {
        assert!(!input.is_composing());
        assert_eq!(input.text().as_ref(), "\u{304b}");
    });
}

/// A password reaches no IME: the field hands it none of its text.
#[gpui::test]
fn a_masked_field_hands_the_ime_no_text(cx: &mut TestAppContext) {
    let (fields, cx) = composing(1, false, cx);
    let text = |cx: &mut VisualTestContext| {
        fields[0]
            .update_in(cx, |input, window, cx| input.text_for_range(0..1, &mut None, window, cx))
    };
    assert_eq!(text(cx).as_deref(), Some("\u{304b}"), "control");
    fields[0].update_in(cx, |input, _, cx| input.set_masked(true, cx));
    assert_eq!(text(cx), None);
}

// ---- the menu grammar (#575) ---------------------------------------------------------------

fn open_at(cx: &mut VisualTestContext, at: Point<Pixels>, items: Vec<MenuItem>) {
    cx.update(|window, cx| open_menu(window, cx, MenuFamily::Floating, at, items));
    frame(cx);
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

/// The labels of a menu stand in one column: at the edge in a list of plain words, behind the icons
/// as soon as one row has one, a submenu's or a list's current choice alike. ✓ is at the right end.
#[gpui::test]
fn the_labels_line_up_and_the_check_is_at_the_end(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let at = point(px(300.0), px(100.0));
    let plain = |label: &'static str| MenuItem::item(label, |_, _| {});
    let labels = |cx: &mut VisualTestContext| {
        let left = bounds(cx, "menu").left();
        ["menu-label-0", "menu-label-1", "menu-label-2"].map(|s| bounds(cx, s).left() - left)
    };
    open_at(
        cx,
        at,
        vec![plain("Plain"), plain("Opus").current(true), plain("Sonnet").current(false)],
    );
    let bare = labels(cx);
    assert!(bare == [bare[0]; 3] && bare[0] < px(20.0), "words begin at the edge: {bare:?}");
    let check = bounds(cx, "menu-check-1");
    assert!(check.left() >= bounds(cx, "menu-label-1").right(), "the check is not at the end");
    assert!(cx.debug_bounds("menu-check-2").is_none(), "a check on a row that isn't current");
    open_at(
        cx,
        at,
        vec![
            plain("Plain"),
            plain("Rename").icon(trunkr_ui::icons::CHECK),
            MenuItem::submenu("More", vec![plain("Deep")]).lead(|_| div().into_any_element()),
        ],
    );
    let behind = labels(cx);
    assert!(behind == [behind[0]; 3], "the labels don't line up: {behind:?}");
    assert!(behind[0] >= bare[0] + px(20.0), "a label is under the icons: {behind:?}");
}

/// A menu is as wide as a row with two ways needs: neither of them is cut.
#[gpui::test]
fn a_row_with_another_way_has_room_for_both(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let (label, other) = ("Open in here", "Your browser");
    let item = MenuItem::item(label, |_, _| {}).or(other, |_, _| {});
    open_at(cx, point(px(300.0), px(100.0)), vec![item.icon(trunkr_ui::icons::CHECK)]);
    let needs = cx.update(|window, _| {
        let run = gpui::TextRun {
            len: label.len(),
            font: gpui::font(trunkr_ui::ui_font()),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let size = px(trunkr_core::chrome::tokens::UI_FONT_SM);
        window.text_system().shape_line(label.into(), size, &[run], None).width()
    });
    let has = bounds(cx, "menu-label-0").size.width;
    assert!(has >= needs, "{has:?} for {needs:?}");
    assert!(bounds(cx, "menu-other-0").right() <= bounds(cx, "menu").right());
}

/// WHEN a menu has a row of pictures THEN one opened by key stands on the first, the arrows go along
/// the pictures and down to the rows, a letter
/// finds a picture as it finds a row, Enter and a click choose, and it keeps its width as the mark
/// moves.
#[gpui::test]
fn a_row_of_pictures_is_reached_by_key_and_pointer(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let ran: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let items = || {
        let tile = |name: &'static str| {
            let ran = ran.clone();
            let choose = move |_: &mut Window, _: &mut App| ran.borrow_mut().push(name);
            Tile::new(trunkr_ui::icons::CHECK, name, format!("Split {name}"), choose)
        };
        vec![
            MenuItem::title("api", |_| div().into_any_element()).under("Claude Code"),
            MenuItem::Tiles(vec![tile("Right"), tile("Down"), tile("Browser")]),
            MenuItem::Separator,
            noting(&ran, "Rename"),
        ]
    };
    let at = point(px(200.0), px(100.0));
    for (strokes, chose) in [
        ("enter", "Right"),
        ("right right enter", "Browser"),
        ("left enter", "Browser"),
        ("right down enter", "Rename"),
        ("d enter", "Down"),
        ("r enter", "Rename"),
        ("r r enter", "Right"),
    ] {
        open_at(cx, at, items());
        keys(cx, strokes);
        assert_eq!(ran.take(), [chose], "{strokes}");
        assert!(cx.debug_bounds("menu").is_none(), "{strokes}: the menu stayed open");
    }
    open_at(cx, at, items());
    let menu = bounds(cx, "menu");
    let [first, second] = ["menu-tile-0", "menu-tile-1"].map(|s| bounds(cx, s));
    // Pixels are whole, a third of the row is not.
    let same = (first.size.width - second.size.width).abs() <= px(1.0);
    assert!(same && first.right() < second.left(), "{first:?} {second:?}");
    hover(cx, "menu-tile-1");
    hover(cx, "menu-tile-0");
    hover(cx, "menu-tile-1");
    assert_eq!(bounds(cx, "menu"), menu, "the menu moved under the pointer");
    // What it says stands beside the menu. The tooltip's clock is the real one.
    let delay = Duration::from_millis(trunkr_core::timers::TooltipClock::DELAY_MS + 20);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    frame(cx);
    frame(cx);
    let tip = bounds(cx, "tooltip");
    assert!(tip.left() >= menu.right() || tip.right() <= menu.left(), "{tip:?} over {menu:?}");
    keys(cx, "enter");
    assert_eq!(ran.take(), ["Down"], "Enter did not take the picture under the pointer");
    open_at(cx, at, items());
    click(cx, first.center());
    assert_eq!(ran.take(), ["Right"]);
}

#[gpui::test]
fn the_right_column_stays_whole_and_the_label_gives_way(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let items = vec![
        MenuItem::item("A label long enough to be cut at the menu's widest point", |_, _| {})
            .right("Ctrl+Shift+Enter"),
    ];
    open_at(cx, point(px(300.0), px(100.0)), items);
    let menu = bounds(cx, "menu");
    let right = bounds(cx, "menu-right-0");
    let label = bounds(cx, "menu-label-0");
    assert!(right.right() <= menu.right(), "the right column spills out of the menu");
    assert!(label.right() <= right.left(), "the label runs into the right column");
    assert!(menu.size.width <= px(320.0), "the menu grew past its widest");
}

fn sub_items(picked: Rc<Cell<u32>>) -> Vec<MenuItem> {
    vec![
        MenuItem::item("Plain", |_, _| {}),
        MenuItem::submenu(
            "More",
            vec![MenuItem::item("Deep", move |_, _| picked.set(picked.get() + 1))],
        )
        .right("value"),
        MenuItem::item("Last", |_, _| {}),
    ]
}

#[gpui::test]
fn hovering_a_submenu_row_opens_it_beside_the_menu(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("hovering a submenu row kept drawing");
    let (_, cx) = setup(cx);
    open_at(cx, point(px(200.0), px(100.0)), sub_items(Rc::default()));
    assert!(cx.debug_bounds("submenu").is_none(), "a submenu before any hover");
    let row = bounds(cx, "menu-row-1");
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    frame(cx);
    let menu = bounds(cx, "menu");
    let sub = bounds(cx, "submenu");
    assert!(sub.left() >= menu.right() - px(4.0), "the submenu is not beside the menu");
    assert!((sub.top() - row.top()).abs() < px(8.0), "the submenu is not level with its row");
}

#[gpui::test]
fn a_pick_in_a_submenu_runs_it_and_closes_both(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("a pick in a submenu kept drawing");
    let (root, cx) = setup(cx);
    let picked = Rc::new(Cell::new(0));
    open_at(cx, point(px(200.0), px(100.0)), sub_items(picked.clone()));
    let row = bounds(cx, "menu-row-1");
    click(cx, row.center());
    assert!(cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open()), "the row closed it");
    // A press on the submenu's own padding, where no row is, is not "outside the menu".
    let sub = bounds(cx, "submenu");
    click(cx, sub.origin + point(px(2.0), px(2.0)));
    let open = cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open());
    assert!(open, "a press inside the submenu closed the menu");
    let deep = bounds(cx, "submenu-row-0");
    click(cx, deep.center());
    assert_eq!(picked.get(), 1, "the pick in the submenu did not run");
    assert!(!cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open()));
    assert!(cx.debug_bounds("submenu").is_none());
}

#[gpui::test]
fn a_submenu_at_the_right_edge_opens_to_the_left(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("a submenu at the right edge kept drawing");
    let (_, cx) = setup(cx);
    let view = cx.update(|window, _| window.viewport_size());
    open_at(cx, point(view.width - px(150.0), px(100.0)), sub_items(Rc::default()));
    let row = bounds(cx, "menu-row-1");
    click(cx, row.center());
    let menu = bounds(cx, "menu");
    let sub = bounds(cx, "submenu");
    assert!(sub.right() <= menu.left() + px(4.0), "the submenu did not flip left");
    assert!(sub.left() >= px(8.0), "the submenu left the window");
}

#[gpui::test]
fn a_lazy_submenu_shows_loading_then_its_rows(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("a lazy submenu kept drawing");
    let (_, cx) = setup(cx);
    let handle: Rc<RefCell<Option<SubmenuHandle>>> = Rc::default();
    let runs = Rc::new(Cell::new(0));
    let (h, r) = (handle.clone(), runs.clone());
    let items = vec![MenuItem::submenu_lazy("Branches", move |sub, _, _| {
        r.set(r.get() + 1);
        *h.borrow_mut() = Some(sub);
    })];
    open_at(cx, point(px(200.0), px(100.0)), items);
    let row = bounds(cx, "menu-row-0");
    click(cx, row.center());
    assert!(cx.debug_bounds("submenu-loading").is_some(), "no Loading… while it loads");
    // Open again while it still loads: the loader runs once.
    click(cx, row.center());
    assert_eq!(runs.get(), 1, "the loader ran again while it loaded");
    let sub = handle.borrow().clone().expect("the loader did not run on open");
    cx.update(|window, cx| {
        sub.ready(vec![MenuItem::item("main", |_, _| {}).current(true)], window, cx)
    });
    frame(cx);
    assert!(cx.debug_bounds("submenu-loading").is_none());
    assert!(cx.debug_bounds("submenu-row-0").is_some(), "its rows did not come");
}

#[gpui::test]
fn a_late_load_after_the_menu_closed_does_nothing(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let handle: Rc<RefCell<Option<SubmenuHandle>>> = Rc::default();
    let h = handle.clone();
    let items =
        vec![MenuItem::submenu_lazy("Branches", move |sub, _, _| *h.borrow_mut() = Some(sub))];
    open_at(cx, point(px(200.0), px(100.0)), items);
    let row = bounds(cx, "menu-row-0");
    click(cx, row.center());
    cx.update(|_, cx| root.read(cx).overlay.clone().update(cx, |h, cx| h.close_menu(cx)));
    frame(cx);
    let sub = handle.borrow().clone().expect("the loader did not run");
    cx.update(|window, cx| sub.failed("git failed", window, cx));
    frame(cx);
    assert!(!cx.update(|_, cx| root.read(cx).overlay.read(cx).menu_open()));
    assert!(cx.debug_bounds("submenu").is_none());
}

/// Hovers the centre of what `selector` names.
fn hover(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    frame(cx);
}

/// Lets the submenu's pause run out on the test clock.
fn wait_out_the_pause(cx: &mut VisualTestContext) {
    let pause = Duration::from_millis(trunkr_core::submenu::SWITCH_MS + 50);
    cx.executor().advance_clock(pause);
    frame(cx);
}

#[gpui::test]
fn resting_on_another_row_closes_the_submenu_after_the_pause(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("resting on another row kept drawing");
    let (_, cx) = setup(cx);
    open_at(cx, point(px(200.0), px(100.0)), sub_items(Rc::default()));
    hover(cx, "menu-row-1");
    hover(cx, "menu-row-2");
    assert!(cx.debug_bounds("submenu").is_some(), "the submenu closed without the pause");
    wait_out_the_pause(cx);
    assert!(cx.debug_bounds("submenu").is_none(), "the submenu stayed after the pause");
}

#[gpui::test]
fn crossing_a_row_into_the_submenu_keeps_it_open(cx: &mut TestAppContext) {
    let _watchdog = Watchdog::start("crossing into a submenu kept drawing");
    let (_, cx) = setup(cx);
    open_at(cx, point(px(200.0), px(100.0)), sub_items(Rc::default()));
    hover(cx, "menu-row-1");
    hover(cx, "menu-row-2");
    hover(cx, "submenu");
    wait_out_the_pause(cx);
    assert!(cx.debug_bounds("submenu").is_some(), "crossing a row on the way closed it");
}

/// #583: a row's × removes what it stands for and closes the menu; a click on an inert row with
/// one does nothing.
#[gpui::test]
fn a_rows_cross_removes_and_the_inert_row_does_nothing(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let removed = Rc::new(Cell::new(0));
    let gone = removed.clone();
    let row = MenuItem::item("run the tests", |_, _| {}).inert();
    open_at(
        cx,
        point(px(300.0), px(100.0)),
        vec![row.removable(move |_, _| gone.set(gone.get() + 1))],
    );
    let row = bounds(cx, "menu-row-0");
    click(cx, row.origin + point(px(12.0), row.size.height / 2.0));
    assert_eq!(removed.get(), 0, "a click on the prompt removed it");
    let cross = bounds(cx, "menu-remove-0");
    assert_eq!(cross.size, gpui::size(px(24.0), px(24.0)), "too small to hit");
    assert!(cross.top() >= row.top() && cross.bottom() <= row.bottom(), "over the next row");
    click(cx, cross.center());
    assert_eq!(removed.get(), 1, "the \u{d7} did not remove it");
    assert!(cx.debug_bounds("menu-row-0").is_none(), "the menu stayed open");
}

// ---- menus that hang off their button (#674) -----------------------------------------------

/// A list of choices with what each does, the labels of three widths.
fn kinds() -> Vec<MenuItem> {
    vec![
        MenuItem::item("Local", |_, _| {}).about("A port here reaches a host behind the server"),
        MenuItem::item("Remote", |_, _| {}).about("A port on the server reaches this PC"),
        MenuItem::item("SOCKS", |_, _| {}).about("Browse as the server"),
    ]
}

/// A window of buttons that open a menu at a left press, as the app's chips do: "left" near the
/// top-left corner, "right" at the right edge and "low" at the bottom edge hang it off
/// themselves, "up" opens it upward. A right-click on any opens the same list through the same
/// opener, as a right-click on a pane's header does. "idle" is marked as a menu's button but
/// opens none by itself (a title bar tool, whose action opens the menu after the press). "ring"
/// has a border its anchor reaches over; "bar" lies in the 40 px a title bar would take.
struct Buttons {
    overlay: Entity<OverlayHost>,
}

impl Render for Buttons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, align: Align, up: bool| {
            let ring = id == "ring";
            div()
                .id(id)
                .debug_selector(move || id.into())
                .absolute()
                .w(px(60.0))
                .h(px(24.0))
                .when(ring, |d| d.border_1().border_color(gpui::black()))
                .child(menu_anchor(align).when(ring, |a| a.inset(px(-1.0))))
                .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                    if up {
                        open_dropdown_above(window, cx, MenuFamily::Floating, e.position, kinds());
                    } else {
                        open_dropdown(window, cx, MenuFamily::Wide, e.position, kinds());
                    }
                })
                .on_mouse_down(MouseButton::Right, |e, window, cx| {
                    open_dropdown(window, cx, MenuFamily::Context, e.position, kinds());
                })
        };
        let idle = div()
            .debug_selector(|| "idle".into())
            .absolute()
            .left(px(300.0))
            .top(px(30.0))
            .w(px(60.0))
            .h(px(24.0))
            .child(menu_anchor(Align::Left));
        let content = div()
            .size_full()
            .child(button("left", Align::Left, false).left(px(40.0)).top(px(30.0)))
            .child(button("right", Align::Right, false).right(px(20.0)).top(px(30.0)))
            .child(button("low", Align::Left, false).left(px(40.0)).bottom(px(12.0)))
            .child(button("up", Align::Left, true).left(px(300.0)).top(px(300.0)))
            .child(button("ring", Align::Left, false).left(px(140.0)).top(px(30.0)))
            .child(button("bar", Align::Left, false).left(px(220.0)).top(px(8.0)))
            .child(idle);
        window_root(content, &self.overlay)
    }
}

fn buttons(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(trunkr_ui::init);
    let (_, vcx) =
        cx.add_window_view(|window, cx| Buttons { overlay: OverlayHost::install(window, cx) });
    vcx.update(|window, _| window.activate_window());
    frame(vcx);
    vcx
}

/// Within the half pixel a menu's place is rounded by.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(0.5)
}

/// The menu a left click in the middle of button `id` opens, and the button.
fn menu_of(cx: &mut VisualTestContext, id: &'static str) -> [gpui::Bounds<Pixels>; 2] {
    let button = bounds(cx, id);
    click(cx, button.center());
    [bounds(cx, "menu"), button]
}

/// #674: a menu opened by a click on a button hangs 4 px below it, left edges in line; it used
/// to open with its corner at the click, in the middle of the button.
#[gpui::test]
fn a_menu_opened_by_a_button_hangs_below_it(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [menu, button] = menu_of(cx, "left");
    assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.top(), button.bottom() + px(4.0)), "not just below it: {menu:?}");
}

/// #674: at the right end of a card or of the window the menu's right edge is the button's, so
/// it grows into the card instead of out of it.
#[gpui::test]
fn a_menu_at_the_right_end_lines_up_on_the_right(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [menu, button] = menu_of(cx, "right");
    assert!(near(menu.right(), button.right()), "not on the button's right edge: {menu:?}");
    assert!(near(menu.top(), button.bottom() + px(4.0)), "not just below it: {menu:?}");
}

/// #675: off a chip with a border the menu lines up with the chip's outer edge, 4 px below it,
/// and a press on the border itself is a press on the chip.
#[gpui::test]
fn a_menu_off_a_bordered_chip_lines_up_with_its_outer_edge(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [menu, ring] = menu_of(cx, "ring");
    assert!(near(menu.left(), ring.left()), "not on the chip's outer edge: {menu:?}");
    assert!(near(menu.top(), ring.bottom() + px(4.0)), "not 4 px below it: {menu:?}");
    shut(cx);
    click(cx, point(ring.left() + px(0.5), ring.center().y));
    let menu = bounds(cx, "menu");
    assert!(near(menu.left(), ring.left()), "a press on the border opened it elsewhere: {menu:?}");
}

/// #674, #675: in a window with its own title bar, a menu button in the bar hangs its menu below
/// the bar, not over its lower edge; one below the bar keeps its own edge.
#[gpui::test]
fn a_menu_off_a_title_bar_button_hangs_below_the_bar(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    cx.update(|window, cx| {
        let host = OverlayHost::for_window(window, cx).expect("an overlay");
        host.update(cx, |h, _| h.set_title_bar(40.0));
    });
    let [menu, button] = menu_of(cx, "bar");
    assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.top(), px(44.0)), "not 4 px below the bar: {menu:?}");
    shut(cx);
    let [menu, button] = menu_of(cx, "left");
    assert!(near(menu.top(), button.bottom() + px(4.0)), "moved off its button: {menu:?}");
}

/// #674: with no room below its button the menu opens above it, the same edge in line.
#[gpui::test]
fn a_menu_without_room_below_opens_above_its_button(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [menu, button] = menu_of(cx, "low");
    assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.bottom(), button.top() - px(4.0)), "not just above it: {menu:?}");
}

/// #674: a menu that opens upward (a chip at the foot of a pane) sits over its chip, not over
/// the click.
#[gpui::test]
fn a_menu_opened_upward_sits_over_its_button(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [menu, button] = menu_of(cx, "up");
    assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.bottom(), button.top() - px(4.0)), "not just above it: {menu:?}");
}

/// Closes the open menu, as Esc does.
fn shut(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let host = OverlayHost::for_window(window, cx).expect("an overlay");
        host.update(cx, |h, cx| h.close_menu(cx));
    });
    frame(cx);
}

/// #714: a second click on a button whose menu is open closes the menu, and it stays closed; a
/// third opens it again. Also for a menu that opens upward, and one an action opens after the
/// press.
#[gpui::test]
fn a_second_click_on_a_button_closes_its_menu(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let open = |cx: &mut VisualTestContext| cx.debug_bounds("menu").is_some();
    for id in ["left", "up", "ring"] {
        let button = bounds(cx, id);
        click(cx, button.center());
        assert!(open(cx), "{id}: the first click opened no menu");
        click(cx, button.center());
        frame(cx);
        assert!(!open(cx), "{id}: the second click opened it again");
        click(cx, button.center());
        assert!(open(cx), "{id}: the third click opened none");
        shut(cx);
    }
    // A title bar tool: its action asks for the menu after the press.
    let at = bounds(cx, "idle").center();
    let pressed = |cx: &mut VisualTestContext| {
        click(cx, at);
        cx.update(|window, cx| open_dropdown(window, cx, MenuFamily::Floating, at, kinds()));
        frame(cx);
        cx.debug_bounds("menu").is_some()
    };
    assert!(pressed(cx), "the action's menu did not open");
    assert!(!pressed(cx), "the action's menu opened again");
    assert!(pressed(cx), "the third press opened none");
}

/// #714: while one button's menu is open, a click on another opens that one's menu, hung off it.
#[gpui::test]
fn a_click_on_another_button_opens_its_menu(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let [_, left] = menu_of(cx, "left");
    let [menu, ring] = menu_of(cx, "ring");
    assert!(near(menu.left(), ring.left()), "not off the other button: {menu:?} {left:?}");
    // And back: the first one's menu opens too.
    let [menu, left] = menu_of(cx, "left");
    assert!(near(menu.left(), left.left()), "not off the first button: {menu:?}");
}

/// The menu `open_dropdown` opens at `at` with no press of its own (a key, an action).
fn asked_at(cx: &mut VisualTestContext, at: Point<Pixels>) -> gpui::Bounds<Pixels> {
    cx.update(|window, cx| open_dropdown(window, cx, MenuFamily::Floating, at, kinds()));
    frame(cx);
    let menu = bounds(cx, "menu");
    shut(cx);
    menu
}

/// #674: a right-click opens its menu at the pointer, also on a button whose own menu hung off
/// it a moment ago and through the same opener; and that button's list asked for by a key opens
/// where it is asked for.
#[gpui::test]
fn a_right_click_menu_stays_at_the_pointer(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    // Its own menu first, then Esc: the button was noted for that press.
    let [_, button] = menu_of(cx, "left");
    shut(cx);
    let at = button.origin + point(px(45.0), px(15.0));
    right_click(cx, at);
    assert_eq!(bounds(cx, "menu").origin, at, "the right-click's menu left the pointer");
    shut(cx);
    assert_eq!(asked_at(cx, at).origin, at, "a key's menu hung off the button");
}

/// #674: a button is a menu's button for the press on it only. The menu that press opens hangs
/// off it, also when an action opens it after the press; the next one asked for does not, nor
/// one after a press elsewhere or a right press on the button.
#[gpui::test]
fn a_noted_button_counts_for_its_own_press_only(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let idle = bounds(cx, "idle");
    let at = idle.center();
    click(cx, at);
    let menu = asked_at(cx, at);
    assert!(near(menu.left(), idle.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.top(), idle.bottom() + px(4.0)), "not just below it: {menu:?}");
    assert_eq!(asked_at(cx, at).origin, at, "the press counted twice");
    click(cx, at);
    click(cx, point(px(500.0), px(500.0)));
    assert_eq!(asked_at(cx, at).origin, at, "noted past a press elsewhere");
    click(cx, at);
    right_click(cx, at);
    assert_eq!(asked_at(cx, at).origin, at, "noted past a right press on it");
}

/// #674: a press on a menu's row that lies over a button is no press on that button: what the
/// row opens is not hung off the button under it.
#[gpui::test]
fn a_press_on_a_menu_over_a_button_is_not_one_on_the_button(cx: &mut TestAppContext) {
    let cx = buttons(cx);
    let button = bounds(cx, "left");
    let again = MenuItem::item("Again", |window, cx| {
        let at = window.mouse_position();
        open_dropdown(window, cx, MenuFamily::Floating, at, kinds());
    });
    let over = button.origin - point(px(10.0), px(10.0));
    cx.update(|window, cx| open_menu(window, cx, MenuFamily::Context, over, vec![again]));
    frame(cx);
    let row = bounds(cx, "menu-row-0");
    let at = point(button.center().x, row.center().y.round());
    assert!(button.contains(&at) && row.contains(&at), "the row does not lie over the button");
    click(cx, at);
    assert_eq!(bounds(cx, "menu").origin, at, "hung off the button under the menu");
}

/// #674: the sentences of a list of choices start at the same x, whatever the labels' widths;
/// `meta` stays right after its label.
#[gpui::test]
fn the_sentences_of_a_list_start_in_one_column(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let at = point(px(300.0), px(100.0));
    cx.update(|window, cx| open_menu(window, cx, MenuFamily::Wide, at, kinds()));
    frame(cx);
    let starts = ["menu-about-0", "menu-about-1", "menu-about-2"].map(|s| bounds(cx, s).left());
    assert!(starts[0] == starts[1] && starts[1] == starts[2], "ragged: {starts:?}");
    assert!(starts[0] - bounds(cx, "menu-label-0").left() >= px(12.0), "over its label");
    open_at(cx, at, vec![MenuItem::item("Local", |_, _| {}).meta("work")]);
    assert!(cx.debug_bounds("menu-about-0").is_none(), "a column for a plain meta");
}

/// The bell's rows are news: a name or a line too long for the menu goes on in the next line, and
/// the menu stays as wide as it may be.
#[gpui::test]
fn a_long_row_of_the_bells_list_wraps(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let row = |label: &str, about: &str| {
        MenuItem::item(label.to_owned(), |_, _| {}).about(about.to_owned()).right("4m")
    };
    let long = "db: ssh: connect to host db.example.com port 22: Connection timed out";
    let rows = vec![
        row("api", "Done"),
        row("api", long),
        row("Fix the login page on small phones and tablets", "Done"),
    ];
    cx.update(|window, cx| {
        open_menu(window, cx, MenuFamily::List, point(px(100.0), px(100.0)), rows)
    });
    frame(cx);
    let high = ["menu-row-0", "menu-row-1", "menu-row-2"].map(|s| bounds(cx, s).size.height);
    assert!(high[1] > high[0] && high[2] > high[0], "a row was cut: {high:?}");
    assert!(bounds(cx, "menu").size.width <= px(420.0));
    // The age stands beside the first line.
    let age = bounds(cx, "menu-right-1");
    assert!(age.center().y < bounds(cx, "menu-row-1").center().y, "{age:?}");
}

// ---- menus by key ---------------------------------------------------------------------------

/// The row of the open menu ("menu") or its submenu ("submenu") that is lit is told by what Enter
/// runs: each row notes its name.
fn noting(ran: &Rc<RefCell<Vec<&'static str>>>, name: &'static str) -> MenuItem {
    let ran = ran.clone();
    MenuItem::item(name, move |_, _| ran.borrow_mut().push(name))
}

fn keys(cx: &mut VisualTestContext, strokes: &str) {
    cx.simulate_keystrokes(strokes);
    frame(cx);
}

/// WHEN a menu is open THEN every key is its own: the arrows go over what cannot be chosen and round
/// the ends, a letter jumps, Enter chooses, and the window behind it gets none of them.
#[gpui::test]
fn an_open_menu_has_the_keyboard(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    // A changed shortcut binds every key again.
    cx.update(|_, cx| trunkr_ui::init(cx));
    cx.update(|_, cx| cx.bind_keys([KeyBinding::new("ctrl-w", CloseSomething, None)]));
    let ran = Rc::default();
    let items = |ran: &Rc<_>| {
        vec![
            MenuItem::Caption("Add".into()),
            noting(ran, "Terminal"),
            noting(ran, "Gone").disabled(),
            MenuItem::Separator,
            noting(ran, "Browser"),
            noting(ran, "Server"),
        ]
    };
    let at = point(px(300.0), px(100.0));
    for (strokes, chose) in [
        ("enter", "Terminal"),
        ("down enter", "Browser"),
        ("up space", "Server"),
        ("end up up enter", "Terminal"),
        ("s enter", "Server"),
        ("down down down enter", "Terminal"),
    ] {
        open_at(cx, at, items(&ran));
        keys(cx, strokes);
        assert_eq!(ran.take(), [chose], "{strokes}");
        assert!(cx.debug_bounds("menu").is_none(), "{strokes}: the menu stayed open");
    }
    open_at(cx, at, items(&ran));
    keys(cx, "ctrl-w x tab");
    assert!(cx.debug_bounds("menu").is_some(), "a key it does not know closed it");
    let closed = |cx: &mut VisualTestContext| cx.update(|_, cx| root.read(cx).closed.get());
    assert_eq!(closed(cx), 0, "a key reached the window behind it");
    keys(cx, "escape");
    assert!(cx.debug_bounds("menu").is_none(), "Esc left it open");
    keys(cx, "ctrl-w");
    assert_eq!(closed(cx), 1, "the window did not get its keys back");
}

/// WHEN the mark is on a row with a submenu THEN Right goes into it, also before its rows are there,
/// and Left and Esc go back one step.
#[gpui::test]
fn the_keys_go_into_a_submenu_and_back(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let at = point(px(200.0), px(100.0));
    let picked: Rc<Cell<u32>> = Rc::default();
    let sub = |cx: &mut VisualTestContext| cx.debug_bounds("submenu").is_some();
    open_at(cx, at, sub_items(picked.clone()));
    keys(cx, "down right");
    assert!(sub(cx), "Right opened nothing");
    keys(cx, "left");
    assert!(!sub(cx) && cx.debug_bounds("menu").is_some(), "Left went back more than a step");
    keys(cx, "enter");
    keys(cx, "escape");
    assert!(!sub(cx) && cx.debug_bounds("menu").is_some(), "Esc went back more than a step");
    keys(cx, "right enter");
    assert_eq!(picked.get(), 1, "Enter did not choose in the submenu");
    assert!(cx.debug_bounds("menu").is_none(), "the menu stayed open");

    let answer: Rc<RefCell<Option<SubmenuHandle>>> = Rc::default();
    let asked = answer.clone();
    let lazy = MenuItem::submenu_lazy("More", move |handle, _, _| {
        asked.replace(Some(handle));
    });
    open_at(cx, at, vec![lazy]);
    keys(cx, "right down enter");
    let handle = answer.take().expect("its rows were not asked for");
    let deep = picked.clone();
    cx.update(|window, cx| {
        let deep = MenuItem::item("Deep", move |_, _| deep.set(deep.get() + 1));
        handle.ready(vec![MenuItem::Caption("Late".into()), deep], window, cx);
    });
    keys(cx, "enter");
    assert_eq!(picked.get(), 2, "the keys were not at the first of the late rows");
}

/// WHEN a submenu's row is a choice of its own THEN a click or Enter takes it, and Right opens its
/// list, whose mark stays where it is as the rows come anew.
#[gpui::test]
fn a_submenus_row_can_be_a_choice(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let at = point(px(200.0), px(100.0));
    let ran: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let answer: Rc<RefCell<Option<SubmenuHandle>>> = Rc::default();
    let usual = || {
        let (ran, asked) = (ran.clone(), answer.clone());
        let list = MenuItem::submenu_lazy("Agent", move |handle, _, _| {
            asked.replace(Some(handle));
        });
        vec![list.chooses(move |_, _| ran.borrow_mut().push("the usual one"))]
    };
    open_at(cx, at, usual());
    keys(cx, "down enter");
    assert_eq!(ran.take(), ["the usual one"]);
    assert!(cx.debug_bounds("menu").is_none(), "the menu stayed open");
    open_at(cx, at, usual());
    let row = bounds(cx, "menu-row-0").center();
    click(cx, row);
    assert_eq!(ran.take(), ["the usual one"]);
    assert!(cx.debug_bounds("menu").is_none(), "the menu stayed open");

    open_at(cx, at, usual());
    keys(cx, "right");
    let handle = answer.take().expect("its rows were not asked for");
    let rows = |cx: &mut VisualTestContext| {
        let rows = vec![noting(&ran, "Work"), noting(&ran, "Play"), noting(&ran, "Home")];
        cx.update(|window, cx| handle.ready(rows, window, cx));
        frame(cx);
    };
    rows(cx);
    keys(cx, "down");
    rows(cx);
    keys(cx, "enter");
    assert_eq!(ran.take(), ["Play"], "the mark moved as the rows came again");
}

/// WHEN a dialog has more than fits THEN Page Up, Page Down, Home and End read on in it.
#[gpui::test]
fn a_long_dialog_is_read_with_the_keyboard(cx: &mut TestAppContext) {
    struct Long;
    impl Render for Long {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().h(px(4000.0)).debug_selector(|| "long".into())
        }
    }
    let (_, cx) = setup(cx);
    cx.update(|window, cx| {
        // It would still be on its way in while it is measured.
        motion::set(cx, Motion { mode: Mode::Off, speed: Speed::Normal });
        let mut opts =
            DialogOptions::new("News", vec![Choice::new("Got it", ChoiceKind::Primary, ())]);
        opts.content = Some(cx.new(|_| Long).into());
        open_dialog(window, cx, opts, |_, _, _| {});
    });
    frame(cx);
    let top = |cx: &mut VisualTestContext, strokes: &str| {
        keys(cx, strokes);
        bounds(cx, "long").top()
    };
    let near = |a: Pixels, b: Pixels| (a - b).abs() < px(1.0);
    let start = top(cx, "home");
    let page = top(cx, "pagedown");
    assert!(page < start, "Page Down did nothing");
    assert!(top(cx, "pagedown") < page);
    assert!(near(top(cx, "pageup"), page), "Page Up is not the way back");
    let end = top(cx, "end");
    assert!(end < page, "End did nothing");
    assert!(near(top(cx, "pagedown"), end), "End is not the end");
    assert!(near(top(cx, "home"), start), "Home is not the beginning");
}

/// A button that opens a menu where the pointer is, as every opener asks for it.
struct KeyButton {
    overlay: Entity<OverlayHost>,
}

impl Render for KeyButton {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let add = Button::new("add", "Add").on_press(|_, window, cx| {
            open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), kinds());
        });
        let content =
            div().size_full().child(div().absolute().left(px(300.0)).top(px(200.0)).child(add));
        window_root(content, &self.overlay)
    }
}

/// WHEN Enter presses a button that opens a menu THEN the menu hangs below the button, wherever the
/// pointer is, and its first row is marked.
#[gpui::test]
fn a_menu_opened_by_enter_hangs_below_its_button(cx: &mut TestAppContext) {
    cx.update(trunkr_ui::init);
    let (_, cx) =
        cx.add_window_view(|window, cx| KeyButton { overlay: OverlayHost::install(window, cx) });
    cx.update(|window, _| window.activate_window());
    frame(cx);
    cx.simulate_mouse_move(point(px(20.0), px(20.0)), None, Modifiers::none());
    cx.update(|window, cx| window.focus_next(cx));
    keys(cx, "enter");
    let (menu, button) = (bounds(cx, "menu"), bounds(cx, "button:add"));
    assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
    assert!(near(menu.top(), button.bottom() + px(4.0)), "not just below it: {menu:?}");
    keys(cx, "enter");
    assert!(cx.debug_bounds("menu").is_none(), "no row was marked");
}

/// WHEN the theme changes while a menu is open THEN its marks take the colours of the new one: one
/// made for the dark is gone on a light tile.
#[gpui::test]
fn a_menus_marks_follow_the_theme(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let drew: Rc<Cell<Option<Rgba>>> = Rc::default();
    let seen = drew.clone();
    let title = MenuItem::title("api", move |t| {
        seen.set(Some(t.text));
        div().into_any_element()
    });
    open_at(cx, point(px(200.0), px(100.0)), vec![title, MenuItem::item("Rename", |_, _| {})]);
    for theme in [ThemeId::Light, ThemeId::Graphite] {
        let colours = *theme.chrome();
        cx.update(|_, cx| {
            trunkr_ui::set_chrome(colours, cx);
            cx.refresh_windows();
        });
        cx.run_until_parked();
        assert_eq!(drew.get(), Some(colours.text));
    }
}
