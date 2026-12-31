//! Picking what a new worktree of a project gets ([`Setup`]): ticks for the files git ignores and the
//! project may need, found in its main folder, and the one command that runs in it. The dialog of a new
//! worktree has it, the first time there is something to offer, and the project's menu always.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::projects::Setup;
use trunkr_core::sftp::visible_name;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git};
use trunkr_git::setup::Offers;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, ScrollArea, Size, TextField,
    TextFieldEvent, TextFieldOptions, Tip, chrome, cut_text, flash_refused, hsla, open_card,
};

use super::commands::NO_PROJECT;
use super::new_worktree::{NO_GIT, field_row_with};
use super::on_disk;
use super::setup::WORKTREE_SETUP;
use super::there::NOT_CONNECTED;
use crate::workspace::Workspace;
use crate::workspace::git::service_on;

// Ctrl+K's "Worktree setup…", of the project the user is in.
gpui::actions!(workspace, [SetUpWorktrees]);

const WIDTH: f32 = 560.0;
/// The ticks show so high; more of them scroll.
const FILES_H: f32 = 150.0;
const ROW: f32 = 24.0;

const COPIES: &str = "Git ignores these files, so a new worktree has none of them";
const RUNS: &str = "Runs once in a new worktree, before its agent starts";

/// What the form tells whoever shows it.
pub(super) enum SetupOut {
    /// What it says changed, or what it found.
    Changed,
    /// Enter in its field.
    Submit,
}

pub(super) struct SetupForm {
    /// `None` until git answered.
    offers: Option<Result<Offers, String>>,
    /// The files that are ticked.
    files: BTreeSet<String>,
    /// The user picked before: nothing is ticked for them.
    asked: bool,
    /// The files that hardly anybody needs show too.
    all: bool,
    run: Entity<TextField>,
    scroll: ScrollHandle,
    looks: Watch,
    _events: Subscription,
}

impl EventEmitter<SetupOut> for SetupForm {}

impl Drop for SetupForm {
    fn drop(&mut self) {
        self.looks.cancel();
    }
}

impl SetupForm {
    /// The form on what the user picked for `root`'s repository, `None` before the first time.
    pub(super) fn new(
        git: Arc<Git>,
        root: String,
        setup: Option<Setup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SetupForm {
        let asked = setup.is_some();
        let setup = setup.unwrap_or_default();
        let opts = TextFieldOptions {
            initial: setup.run.clone().into(),
            placeholder: "Nothing".into(),
            ..TextFieldOptions::default()
        };
        let run = cx.new(|cx| TextField::new(opts, cx));
        let events = cx.subscribe_in(&run, window, |_, _, event, _, cx| {
            cx.notify();
            cx.emit(match event {
                TextFieldEvent::Changed => SetupOut::Changed,
                TextFieldEvent::Submit => SetupOut::Submit,
            });
        });
        let looks = Watch::default();
        let watch = looks.clone();
        let look = cx.background_executor().spawn(async move { git.setup_offers(&root, &watch) });
        cx.spawn(async move |this, cx| {
            let offers = look.await;
            let _ = this.update(cx, |this, cx| this.found(offers, cx));
        })
        .detach();
        SetupForm {
            offers: None,
            files: setup.files.into_iter().collect(),
            asked,
            all: false,
            run,
            scroll: ScrollHandle::new(),
            looks,
            _events: events,
        }
    }

    fn found(&mut self, offers: Result<Offers, String>, cx: &mut Context<Self>) {
        if let (Ok(offers), false) = (&offers, self.asked) {
            let likely = offers.files.iter().filter(|file| file.likely);
            self.files.extend(likely.map(|file| file.path.clone()));
        }
        self.offers = Some(offers);
        cx.notify();
        cx.emit(SetupOut::Changed);
    }

    /// Whether there is a reason to show it to somebody who did not ask for it.
    pub(super) fn has_something(&self) -> bool {
        matches!(&self.offers, Some(Ok(offers)) if offers.say_something())
    }

    pub(super) fn setup(&self, cx: &gpui::App) -> Setup {
        Setup::new(self.files.iter().cloned(), &self.run.read(cx).text(cx))
    }

    pub(super) fn is_composing(&self, cx: &gpui::App) -> bool {
        self.run.read(cx).is_composing(cx)
    }

    /// The files with a tick of their own, each with whether it is there: the likely ones and those that
    /// were picked, or all. And how many more there are.
    fn listed(&self) -> (Vec<(String, bool)>, usize) {
        let found = match &self.offers {
            Some(Ok(offers)) => offers.files.as_slice(),
            _ => &[],
        };
        let is_listed = |path: &String| found.iter().any(|file| file.path == *path);
        let answered = matches!(self.offers, Some(Ok(_)));
        // One that is not among them may have gone, or be one of too many.
        let own = self.files.iter().filter(|path| !is_listed(path));
        let mut listed: Vec<(String, bool)> = own.map(|path| (path.clone(), !answered)).collect();
        let shows = |path: &String, likely: bool| self.all || likely || self.files.contains(path);
        let more = found.iter().filter(|file| !shows(&file.path, file.likely)).count();
        let found = found.iter().filter(|file| shows(&file.path, file.likely));
        listed.extend(found.map(|file| (file.path.clone(), true)));
        (listed, more)
    }

    fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let says = |text: String| {
            let line = cut_text("setup-files-say", text).text_color(hsla(t.text_faint));
            let line = line.text_size(px(tokens::UI_FONT_SM));
            div().flex().items_center().h(px(tokens::CTL_H)).child(line).into_any_element()
        };
        let (listed, more) = self.listed();
        if listed.is_empty() && more == 0 {
            return says(match &self.offers {
                None => "Looking for files git ignores\u{2026}".into(),
                Some(Ok(_)) => "Git ignores no file here that is worth a copy".into(),
                Some(Err(why)) => visible_name(why),
            });
        }
        let height = listed.len() as f32 * ROW;
        let rows = listed.into_iter().enumerate().map(|(at, (path, there))| {
            let (id, on) = (path.clone(), self.files.contains(&path));
            let tick = Checkbox::new(("setup-file", at), on).dense().cut(visible_name(&path));
            let tick = tick.on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                match on {
                    true => this.files.insert(id.clone()),
                    false => this.files.remove(&id),
                };
                cx.emit(SetupOut::Changed);
                cx.notify();
            }));
            let gone = (!there).then(|| {
                let word = div().flex_none().text_size(px(tokens::UI_FONT_XS));
                let word = word.text_color(hsla(t.text_faint)).child("not there");
                Tip::new(("setup-gone", at), "The project's folder has none now", word)
            });
            div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .h(px(ROW))
                .debug_selector(move || format!("setup-file-{at}"))
                .child(div().flex_1().min_w(px(0.0)).child(tick))
                .children(gone)
        });
        let rows = div().flex().flex_col().pr(px(8.0)).children(rows);
        let scrolls = height > FILES_H;
        let rows = ScrollArea::new("setup-files", &self.scroll).bar_in_margin().child(rows);
        let more = (more > 0).then(|| {
            let says = if more == 1 { "1 more".to_owned() } else { format!("{more} more") };
            div().flex().pt(px(tokens::SPACE_XS)).ml(px(-8.0)).child(
                Button::new("setup-more", says)
                    .variant(ButtonVariant::Text)
                    .size(Size::Compact)
                    .on_press(cx.listener(|this, _, _, cx| {
                        this.all = true;
                        cx.notify();
                    })),
            )
        });
        div()
            .flex()
            .flex_col()
            .pt(px((tokens::CTL_H - ROW) / 2.0))
            .child(div().h(px(if scrolls { FILES_H } else { height })).child(rows))
            .children(more)
            .into_any_element()
    }
}

impl Focusable for SetupForm {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.run.read(cx).focus_handle(cx)
    }
}

impl Render for SetupForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let files = div().flex_1().min_w(px(0.0)).child(self.render_files(cx));
        let proposed = match &self.offers {
            Some(Ok(offers)) => offers.run,
            _ => None,
        };
        let blank = self.run.read(cx).text(cx).trim().is_empty();
        let proposed = proposed.filter(|_| blank).map(|run| {
            let take = cx.listener(move |this, _: &trunkr_ui::Pressed, window, cx| {
                this.run.update(cx, |field, cx| field.set_text(run, cx));
                window.focus(&this.focus_handle(cx), cx);
                cx.emit(SetupOut::Changed);
                cx.notify();
            });
            Button::new("setup-propose", format!("Use {run}")).size(Size::Regular).on_press(take)
        });
        let run = div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_1().min_w(px(0.0)).child(self.run.clone()))
            .children(proposed);
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .child(field_row_with("Copy files", COPIES, &t).child(files))
            .child(field_row_with("Run once", RUNS, &t).child(run))
    }
}

/// The form in a card of its own.
struct SetupCard {
    workspace: WeakEntity<Workspace>,
    /// One of the project's saved entries' ids.
    project: String,
    form: Entity<SetupForm>,
    card: Option<CardHandle>,
    _events: Subscription,
}

impl SetupCard {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let setup = self.form.read(cx).setup(cx);
        self.close(window, cx);
        let id = self.project.clone();
        let _ = self.workspace.update(cx, |ws, cx| match ws.project_of_entry(&id).cloned() {
            Some(project) => ws.keep_setup(&project, setup, cx),
            None => flash_refused(window, cx, super::manage::REMOVED),
        });
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }
}

impl Render for SetupCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = Button::new("setup-cancel", "Cancel")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let save = Button::new("setup-save", "Save")
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.save(window, cx)));
        div().flex().flex_col().child(self.form.clone()).child(
            div()
                .flex()
                .justify_end()
                .gap(px(tokens::SPACE_SM))
                .mt(px(tokens::SPACE_LG))
                .child(cancel)
                .child(save),
        )
    }
}

impl Workspace {
    pub(in crate::workspace) fn set_up_worktrees_here(
        &mut self,
        _: &SetUpWorktrees,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.ask_setup(&id, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    /// "Worktree setup…": what new worktrees of project `id` get.
    pub(in crate::workspace) fn ask_setup(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).cloned() else {
            return flash_refused(window, cx, super::manage::REMOVED);
        };
        if !self.is_reachable(&project.folder) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        let Some(root) = self.trusted_root(id) else {
            return flash_refused(window, cx, NO_GIT);
        };
        if on_disk(&project.folder).0 != Disk::Here {
            return flash_refused(window, cx, "Not for projects on a server");
        }
        let setup = self.projects.kept.setup_of(&project).cloned();
        let (git, workspace) = (service_on(&Disk::Here, cx), cx.weak_entity());
        let card = cx.new(|cx| {
            let form = cx.new(|cx| SetupForm::new(git, root, setup, window, cx));
            let events = cx.subscribe_in(
                &form,
                window,
                |this: &mut SetupCard, form, out, w, cx| match out {
                    SetupOut::Submit if !form.read(cx).is_composing(cx) => this.save(w, cx),
                    _ => cx.notify(),
                },
            );
            let project = project.id.clone();
            SetupCard { workspace, project, form, card: None, _events: events }
        });
        let focus = card.read(cx).form.focus_handle(cx);
        let opts = CardOptions {
            title: format!("{WORKTREE_SETUP} \u{b7} {}", visible_name(&project.name)).into(),
            content: card.clone().into(),
            focus,
            width: WIDTH,
            form: true,
            can_dismiss: None,
            close_button: true,
        };
        let handle = open_card(window, cx, opts, |_, _| {});
        card.update(cx, |card, _| card.card = handle);
    }
}
