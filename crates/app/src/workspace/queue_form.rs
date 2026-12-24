//! "Queue a follow-up…" (#291): the prompt and its "Repeat until…" toggle, a one-line goal and a
//! number of rounds.

use std::rc::Rc;

use gpui::{
    App, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*, px,
};
use manifold_core::chrome::tokens;
use manifold_pulse::queue::{LOOP_DEFAULT_ROUNDS, LOOP_MAX_ROUNDS, LoopSpec, normalize_loop};
use manifold_ui::{
    Checkbox, Choice, ChoiceKind, DialogOptions, Select, SelectEvent, Size, TextField,
    TextFieldEvent, TextFieldOptions, chrome, hsla, open_dialog,
};

/// What Queue takes: the prompt and, for a loop, what makes it one.
pub(super) type Queued = (String, Option<LoopSpec>);

struct QueueForm {
    prompt: Entity<TextField>,
    repeat: bool,
    goal: Entity<TextField>,
    rounds: Entity<Select>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl QueueForm {
    fn new(cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, cx: &mut Context<Self>| {
            let placeholder = placeholder.into();
            let opts = TextFieldOptions { placeholder, ..TextFieldOptions::default() };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let prompt = field("e.g. now run the tests and fix what fails", cx);
        let goal = field("e.g. all tests pass", cx);
        let labels = (1..=LOOP_MAX_ROUNDS).map(|n| n.to_string().into()).collect();
        let default = LOOP_DEFAULT_ROUNDS as usize - 1;
        let rounds = cx.new(|cx| Select::new(Size::Regular, labels, default, cx));
        // Typing takes a stale refusal away; Enter does not (it is what showed it).
        let typed = |form: &mut Self, _, event: &TextFieldEvent, cx: &mut Context<Self>| {
            if matches!(event, TextFieldEvent::Changed) {
                form.error = None;
                cx.notify();
            }
        };
        let subscriptions = vec![
            cx.subscribe(&prompt, typed),
            cx.subscribe(&goal, typed),
            cx.subscribe(&rounds, |_, _, _: &SelectEvent, cx| cx.notify()),
        ];
        QueueForm {
            prompt,
            repeat: false,
            goal,
            rounds,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn set_repeat(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.repeat = on;
        self.error = None;
        if on {
            window.focus(&self.goal.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// What the fields hold, or what is missing and the field that wants it. A repeat without a
    /// goal is refused, never queued as a plain prompt: running once would look like success.
    fn entered(&self, cx: &App) -> Result<Queued, (&'static str, Entity<TextField>)> {
        let prompt = self.prompt.read(cx).text(cx).trim().to_owned();
        if prompt.is_empty() {
            return Err(("Write the prompt", self.prompt.clone()));
        }
        if !self.repeat {
            return Ok((prompt, None));
        }
        let rounds = self.rounds.read(cx).selected() as u32 + 1;
        match normalize_loop(&self.goal.read(cx).text(cx), rounds) {
            Some(spec) => Ok((prompt, Some(spec))),
            None => Err(("Write the goal", self.goal.clone())),
        }
    }
}

impl Render for QueueForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let field = |text: &'static str, control: gpui::AnyElement| {
            let label =
                div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim)).child(text);
            div().flex().flex_col().gap(px(5.0)).child(label).child(control)
        };
        let this = cx.weak_entity();
        let toggle = Checkbox::new("queue-repeat", self.repeat)
            .dense()
            .title("Repeat until\u{2026}")
            .on_toggle(move |on, window, cx| {
                let _ = this.update(cx, |form, cx| form.set_repeat(*on, window, cx));
            });
        let repeat = self.repeat.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(field("Goal", self.goal.clone().into_any_element()))
                .child(field("Rounds", self.rounds.clone().into_any_element()))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(self.prompt.clone())
            .child(toggle)
            .children(repeat)
            .children(self.error.clone().map(|error| {
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.danger)).child(error)
            }))
    }
}

/// The dialog. `on_queue` gets what was entered; Esc, the ✕ and Cancel queue nothing.
pub(super) fn ask(
    window: &mut Window,
    cx: &mut App,
    on_queue: impl FnOnce(Queued, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(QueueForm::new);
    let check = form.clone();
    let mut queue = Choice::new("Queue", ChoiceKind::Primary, true);
    queue.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        let Err((why, field)) = check.read(cx).entered(cx) else { return true };
        check.update(cx, |form, cx| {
            form.error = Some(why.into());
            cx.notify();
        });
        window.focus(&field.focus_handle(cx), cx);
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new("Queue a follow-up for this pane", vec![cancel, queue]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(form.read(cx).prompt.focus_handle(cx));
    open_dialog(window, cx, opts, move |queue, window, cx| {
        if queue && let Ok(queued) = form.read(cx).entered(cx) {
            on_queue(queued, window, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn setup(cx: &mut TestAppContext) -> (Entity<QueueForm>, &mut VisualTestContext) {
        cx.update(manifold_ui::init);
        let (view, cx) = cx.add_window_view(|_, cx| QueueForm::new(cx));
        cx.run_until_parked();
        (view, cx)
    }

    fn fill(field: &Entity<TextField>, text: &str, cx: &mut VisualTestContext) {
        field.update(cx, |f, cx| f.set_text(text, cx));
    }

    fn entered(view: &Entity<QueueForm>, cx: &mut VisualTestContext) -> Result<Queued, String> {
        cx.update(|_, cx| view.read(cx).entered(cx).map_err(|(why, _)| why.to_owned()))
    }

    #[gpui::test]
    fn a_plain_prompt_needs_only_its_text(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        assert_eq!(entered(&view, cx), Err("Write the prompt".to_owned()));
        let (prompt, goal) = cx.update(|_, cx| {
            let form = view.read(cx);
            (form.prompt.clone(), form.goal.clone())
        });
        fill(&prompt, "  run the tests ", cx);
        // A goal left behind by a toggle that went off again is no loop.
        fill(&goal, "green", cx);
        assert_eq!(entered(&view, cx), Ok(("run the tests".to_owned(), None)));
    }

    #[gpui::test]
    fn a_repeat_wants_a_goal_and_defaults_to_five_rounds(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (prompt, goal) = cx.update(|_, cx| {
            let form = view.read(cx);
            (form.prompt.clone(), form.goal.clone())
        });
        fill(&prompt, "retry", cx);
        cx.update(|window, cx| view.update(cx, |form, cx| form.set_repeat(true, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(goal.focus_handle(cx).is_focused(window), "the goal is what comes next");
        });
        assert_eq!(entered(&view, cx), Err("Write the goal".to_owned()));
        fill(&goal, "  all  tests pass ", cx);
        let spec = LoopSpec { goal: "all tests pass".into(), max: LOOP_DEFAULT_ROUNDS };
        assert_eq!(entered(&view, cx), Ok(("retry".to_owned(), Some(spec))));
    }
}
