//! Who commits, asked when git knows nobody: a name and an email, which git then keeps for every
//! project on that computer. What asked goes on right after, with what it was pressed on.

use std::rc::Rc;

use gpui::{Context, Entity, Focusable, Render, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_git::changes::identity_error;
use trunkr_git::service::{Disk, RepoAt};
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, Problem, TextField, TextFieldEvent, TextFieldOptions,
    chrome, open_dialog,
};

use super::GitPanel;
use super::changes::Later;
use super::next::Press;
use crate::servers;
use crate::workspace::git_on;

struct Form {
    name: Entity<TextField>,
    email: Entity<TextField>,
    problem: Problem,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(self.name.clone())
            .child(self.email.clone())
            .child(self.problem.line(&t))
    }
}

impl GitPanel {
    /// Asks who commits in the checkout `at`, and goes on with `press` once it is known.
    pub(super) fn ask_identity(
        &self,
        at: RepoAt,
        press: Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = |placeholder: &'static str, cx: &mut Context<Self>| {
            let opts = TextFieldOptions { placeholder: placeholder.into(), ..Default::default() };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let (name, email) = (field("Your name", cx), field("Your email", cx));
        let fields = (name.clone(), email.clone());
        let form = cx.new(|cx| {
            for field in [&name, &email] {
                // What was wrong is being put right.
                cx.subscribe(field, |form: &mut Form, _, event: &TextFieldEvent, cx| {
                    if *event == TextFieldEvent::Changed {
                        form.problem.clear();
                        cx.notify();
                    }
                })
                .detach();
            }
            Form { name, email, problem: Problem::default() }
        });
        let typed = move |cx: &gpui::App| {
            let text = |field: &Entity<TextField>| field.read(cx).text(cx).trim().to_owned();
            (text(&fields.0), text(&fields.1))
        };
        let (said, check) = (typed.clone(), form.clone());
        let what = press.name();
        // As the button that was pressed: it pushes too.
        let plan = &press.plan;
        let says = match (&plan.commit, &plan.pull, &plan.push) {
            (Some(_), None, Some(_)) => "Commit and push",
            (Some(_), Some(_), Some(_)) => "Commit and sync",
            (None, Some(_), Some(_)) => "Sync",
            _ => what,
        };
        let mut go_on = Choice::new(says, ChoiceKind::Primary, true);
        go_on.validate = Some(Rc::new(move |window: &mut Window, cx: &mut gpui::App| {
            let (name, email) = said(cx);
            let Some(why) = identity_error(&name, &email) else { return true };
            // The name alone is wrong where any email would not help.
            let of_name = identity_error(&name, "a@b").is_some();
            let field = check.update(cx, |form, cx| {
                form.problem.set(why);
                cx.notify();
                if of_name { form.name.clone() } else { form.email.clone() }
            });
            window.focus(&field.focus_handle(cx), cx);
            false
        }));
        let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
        let mut opts = DialogOptions::new("Who commits?", vec![cancel, go_on]);
        let place = match &at.disk {
            Disk::Here => trunkr_core::here!().to_owned(),
            Disk::Server(id) => servers::name(id, cx).unwrap_or_else(|| "the server".into()),
        };
        opts.body = Some(format!("Git keeps this for all your projects on {place}.").into());
        opts.focus_view = Some(form.read(cx).name.focus_handle(cx));
        opts.content = Some(form.into());
        opts.focus = 1;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |yes, window, cx| {
            if !yes {
                return;
            }
            let ((name, email), git, on) = (typed(cx), git_on(&at.disk, cx), at.clone());
            let kept =
                cx.background_executor().spawn(async move { git.set_identity(&on, &name, &email) });
            let _ = this.update(cx, |_, cx| {
                cx.spawn_in(window, async move |this, cx| {
                    let kept = kept.await;
                    let _ = this.update_in(cx, |this, window, cx| match kept {
                        Ok(()) => {
                            let press = Later::Do(Box::new(move |this, at, window, cx| {
                                this.run_plan(at, press, window, cx)
                            }));
                            this.start(at, press, window, cx);
                        }
                        Err(why) => {
                            this.failed(what, why, this.is_at(&at), window, cx);
                        }
                    });
                })
                .detach();
            });
        });
    }
}
