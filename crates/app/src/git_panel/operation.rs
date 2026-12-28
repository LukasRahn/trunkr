//! A merge, a rebase or a pick that is open: the bar that says so and takes it on, over or back, and
//! the two sides of a file in conflict.

use gpui::{Context, Div, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Conflict, Entry, EntryKind};
use trunkr_git::operation::{Choice, Go, Kind, Operation, Resolved};
use trunkr_git::service::{Git, RepoAt};
use trunkr_ui::{
    Button, ButtonVariant, ChoiceKind, DialogOptions, MenuFamily, MenuItem, Pressed, Size, Tip,
    cut_text, hsla, menu_anchor, open_dropdown,
};

use super::changes::{Later, NO_NAME, split};
use super::{GitPanel, Job, Open, Shows, keeps_keys};
use crate::icons;

/// What an operation other than a plain commit is at: "Merging · 2 conflicts",
/// "Rebasing feat/login · 3 of 7".
fn operation_line(open: &Operation, conflicts: usize) -> String {
    let what = match open.kind {
        Kind::Merge => "Merging",
        Kind::Rebase => "Rebasing",
        Kind::Am => "Applying patches",
        Kind::CherryPick => "Picking a commit",
        Kind::Revert => "Reverting",
    };
    let branch = open.branch.as_deref().map(|name| format!(" {}", visible_name(name)));
    let step = open.step.map(|(now, all)| format!("{now} of {all}"));
    let conflicts = match conflicts {
        0 => None,
        1 => Some("1 conflict".to_owned()),
        n => Some(format!("{n} conflicts")),
    };
    let first = format!("{what}{}", branch.unwrap_or_default());
    [Some(first), step, conflicts].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}

/// What is said of it: the question before it ends, its name, and once it is over.
fn words(kind: Kind) -> (&'static str, &'static str, &'static str) {
    match kind {
        Kind::Merge => ("Abort the merge?", "Merge", "Merge finished"),
        Kind::Rebase => ("Abort the rebase?", "Rebase", "Rebase finished"),
        Kind::Am => ("Abort the patches?", "Patches", "Patches applied"),
        Kind::CherryPick => ("Abort the cherry-pick?", "Cherry-pick", "Commit picked"),
        Kind::Revert => ("Abort the revert?", "Revert", "Commit reverted"),
    }
}

/// What a conflict is about. git calls the side a rebase puts the commits on "ours".
pub(super) fn conflict_text(conflict: Conflict, during: Option<Kind>) -> &'static str {
    let rebase = during == Some(Kind::Rebase);
    match conflict {
        Conflict::BothChanged => "Both changed",
        Conflict::BothAdded => "Both added",
        Conflict::BothDeleted => "Both deleted",
        Conflict::AddedHere if rebase => "Added in the base",
        Conflict::AddedThere if rebase => "Added by my commit",
        Conflict::DeletedHere if rebase => "Deleted in the base",
        Conflict::DeletedThere if rebase => "Deleted by my commit",
        Conflict::AddedHere => "Added here",
        Conflict::AddedThere => "Added there",
        Conflict::DeletedHere => "Deleted here",
        Conflict::DeletedThere => "Deleted there",
    }
}

/// The names of git's "ours" and "theirs". None open: a stash came back.
fn sides(during: Option<Kind>) -> (&'static str, &'static str) {
    match during {
        Some(Kind::Merge) => ("Keep mine", "Keep theirs"),
        Some(Kind::Rebase) => ("Keep the base's", "Keep my commit's"),
        Some(Kind::Am) => ("Keep mine", "Keep the patch's"),
        Some(Kind::CherryPick) => ("Keep mine", "Keep the commit's"),
        Some(Kind::Revert) => ("Keep mine", "Keep the revert's"),
        None => ("Keep the branch's", "Keep what was put aside"),
    }
}

/// What can become of a file in conflict.
pub(super) fn choices(
    conflict: Conflict,
    kind: EntryKind,
    during: Option<Kind>,
) -> Vec<(&'static str, Choice)> {
    let (ours, theirs) = sides(during);
    let (resolved, delete) =
        (("Mark resolved", Choice::AsItIs), ("Delete the file", Choice::Delete));
    match conflict {
        // Which commit it is at is chosen in it.
        _ if kind != EntryKind::File => vec![resolved],
        Conflict::BothChanged | Conflict::BothAdded => {
            vec![(ours, Choice::Ours), (theirs, Choice::Theirs), resolved]
        }
        Conflict::DeletedHere | Conflict::DeletedThere => {
            vec![("Keep the file", Choice::AsItIs), delete]
        }
        Conflict::BothDeleted | Conflict::AddedHere | Conflict::AddedThere => {
            vec![resolved, delete]
        }
    }
}

impl GitPanel {
    /// What git is in the middle of here, while it is, and the way out of it. The merge's Continue is
    /// the commit button.
    pub(super) fn render_operation(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let operation = open.operation.as_ref()?;
        let conflicts = open.changes.status.conflicts;
        let running = self.job().filter(|job| job.shows == Shows::Bar);
        let colour = if conflicts > 0 { t.warning } else { t.text_dim };
        let line = cut_text("git-operation", operation_line(operation, conflicts));
        let line = line.flex_1().min_w(px(0.0)).text_color(hsla(colour));
        let end = match running {
            Some(job) => div()
                .text_color(hsla(t.text_dim))
                .child(self.render_running(job, t, cx))
                .into_any_element(),
            None => Button::new("git-abort", "Abort")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.ask_abort(window, cx)))
                .into_any_element(),
        };
        let first = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .child(line)
            .child(div().flex_none().child(end));
        let ask = (conflicts > 0).then(|| self.ask_agent_button(cx));
        let steps = (operation.kind != Kind::Merge).then(|| {
            let ready = conflicts == 0 && running.is_none();
            let on = Button::new("git-continue", "Continue")
                .variant(if ready { ButtonVariant::Primary } else { ButtonVariant::Standard })
                .size(Size::Compact)
                .disabled(!ready)
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.go(Go::On, window, cx)));
            let on = match conflicts {
                0 => on.into_any_element(),
                _ => {
                    let why = "Resolve the conflicts first";
                    Tip::new("git-continue-tip", why, on).into_any_element()
                }
            };
            let over = Button::new("git-skip", "Skip")
                .size(Size::Compact)
                .disabled(running.is_some())
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.ask_skip(window, cx)));
            [on, Tip::new("git-skip-tip", "Go on without this commit", over).into_any_element()]
        });
        let more = (steps.is_some() || ask.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(tokens::SPACE_XS))
                .pb(px(tokens::SPACE_SM))
                .children(steps.into_iter().flatten())
                .children(ask)
        });
        let bar = keeps_keys(div()).flex().flex_none().flex_col().px(px(tokens::SPACE_MD));
        Some(bar.child(first).children(more))
    }

    fn ask_abort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let Some(operation) = open.operation.clone() else { return };
        let mut body = "What you resolved so far is lost.".to_owned();
        if self.agent_works(&open.at, cx) {
            body.push_str(" An agent is working here.");
        }
        self.ask_go(words(operation.kind).0, body, "Abort", "Keep going", Go::Back, window, cx);
    }

    fn ask_skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        // Nothing of the commit is left to lose.
        if !open.has_changes() {
            return self.go(Go::Over, window, cx);
        }
        let body = "Its changes are left out.".to_owned();
        self.ask_go("Skip this commit?", body, "Skip", "Cancel", Go::Over, window, cx);
    }

    /// Asks, and goes on only while it is still at the same step.
    #[allow(clippy::too_many_arguments)]
    fn ask_go(
        &mut self,
        title: &'static str,
        body: String,
        yes: &'static str,
        no: &'static str,
        how: Go,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = |this: &Self| this.open().map(|open| (open.at.key(), open.operation.clone()));
        let (this, before) = (cx.weak_entity(), asked(self));
        let question = DialogOptions::yes_no(title, body, (yes, ChoiceKind::Danger), no);
        self.ask(question, window, cx, move |sure, window, cx| {
            if sure {
                let _ = this.update(cx, |this, cx| {
                    if asked(this) == before {
                        this.go(how, window, cx);
                    } else {
                        this.tell(Err("This moved on. Look again"), window, cx);
                    }
                });
            }
        });
    }

    fn go(&mut self, how: Go, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        let Some(operation) = self.open().and_then(|open| open.operation.clone()) else { return };
        let (_, what, over) = words(operation.kind);
        let (says, said) = match how {
            Go::On => ("Continuing\u{2026}", over),
            Go::Over => ("Skipping\u{2026}", over),
            Go::Back => ("Aborting\u{2026}", "Aborted"),
        };
        let work = move |git: &Git, at: &RepoAt| git.go(at, &operation, how);
        let job = Job::new(Shows::Bar, says);
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            this.ended(what, said, done, here, window, cx)
        });
    }

    /// What can become of a file in conflict, for its row's button and its menu.
    pub(super) fn conflict_items(&self, entry: &Entry, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let (Some(open), Some(conflict)) = (self.open(), entry.conflict) else {
            return Vec::new();
        };
        let during = open.operation.as_ref().map(|open| open.kind);
        let item = |(label, choice): (&'static str, Choice)| {
            let (this, at, entry) = (cx.weak_entity(), open.at.clone(), entry.clone());
            let named = entry.has_valid_name();
            let item = MenuItem::item(label, move |window, cx| {
                let (at, entry) = (at.clone(), entry.clone());
                let _ =
                    this.update(cx, |this, cx| this.resolve(at, entry, choice, false, window, cx));
            });
            let glyph = match choice {
                Choice::Ours => icons::BACK,
                Choice::Theirs => icons::FORWARD,
                Choice::Delete => icons::TRASH,
                Choice::AsItIs => icons::CHECK,
            };
            let item = item.icon(glyph);
            if named { item } else { item.disabled().tip(NO_NAME) }
        };
        choices(conflict, entry.kind, during).into_iter().map(item).collect()
    }

    /// The button at the end of a conflict's row; `what` happened to the file on both sides is its
    /// tooltip.
    pub(super) fn resolve_button(
        &self,
        id: SharedString,
        entry: &Entry,
        what: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let entry = entry.clone();
        let button = Button::new(id.clone(), "Resolve").variant(ButtonVariant::Text).on_press(
            cx.listener(move |this, _: &Pressed, window, cx| {
                let items = this.conflict_items(&entry, cx);
                open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
            }),
        );
        // The row under it opens the file.
        div()
            .id(SharedString::from(format!("{id}-hold")))
            .relative()
            .flex_none()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Tip::new(SharedString::from(format!("{id}-tip")), what, button))
            .child(menu_anchor(Align::Right))
    }

    /// Resolves the conflict in `entry` as it was on screen. While something runs it waits for that.
    /// `sure`: also with conflict marks left in the file.
    fn resolve(
        &mut self,
        at: RepoAt,
        entry: Entry,
        choice: Choice,
        sure: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolve = Later::Do(Box::new(move |this, at, window, cx| {
            this.run_resolve(at, entry, choice, sure, window, cx)
        }));
        self.start(at, resolve, window, cx);
    }

    fn run_resolve(
        &mut self,
        at: RepoAt,
        entry: Entry,
        choice: Choice,
        sure: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (shown, on) = (entry.clone(), at.clone());
        let work = move |git: &Git, at: &RepoAt| git.resolve(at, &shown, choice, sure);
        self.run(
            at,
            Job::quiet(),
            window,
            cx,
            work,
            move |this, done, here, window, cx| match done {
                Ok(Resolved::Done) => {}
                Ok(Resolved::MarksLeft) => {
                    let title = format!("Conflict marks are still in {}", name(&entry));
                    if !here {
                        return this.failed("Mark resolved", title, here, window, cx);
                    }
                    let body = "The lines with <<<<<<< and >>>>>>> stay in it.";
                    let (panel, yes) = (cx.weak_entity(), "Mark resolved anyway");
                    let yes = (yes, ChoiceKind::Primary);
                    let mut question = DialogOptions::yes_no(title, body, yes, "Cancel");
                    question.guarded = true;
                    this.ask(question, window, cx, move |sure, window, cx| {
                        if sure {
                            let _ = panel.update(cx, |this, cx| {
                                this.resolve(on, entry, choice, true, window, cx)
                            });
                        }
                    });
                }
                Err(why) => this.failed("Resolve", why, here, window, cx),
            },
        );
    }
}

fn name(entry: &Entry) -> String {
    visible_name(split(&entry.path).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_operation_says_how_far_it_is() {
        let line = |kind, branch: Option<&str>, step, conflicts| {
            let branch = branch.map(str::to_owned);
            operation_line(&Operation { kind, id: String::new(), branch, step }, conflicts)
        };
        assert_eq!(line(Kind::Merge, None, None, 2), "Merging \u{b7} 2 conflicts");
        let login = Some("feat/login");
        let rebase = line(Kind::Rebase, login, Some((3, 7)), 0);
        assert_eq!(rebase, "Rebasing feat/login \u{b7} 3 of 7");
        let rebase = line(Kind::Rebase, login, Some((3, 7)), 1);
        assert_eq!(rebase, "Rebasing feat/login \u{b7} 3 of 7 \u{b7} 1 conflict");
        let patches = line(Kind::Am, None, Some((2, 5)), 0);
        assert_eq!(patches, "Applying patches \u{b7} 2 of 5");
        assert_eq!(line(Kind::CherryPick, None, None, 0), "Picking a commit");
        assert_eq!(line(Kind::Revert, None, None, 0), "Reverting");
    }

    #[test]
    fn a_conflict_offers_its_two_sides_by_the_name_they_have_there() {
        let offers = |conflict, during| choices(conflict, EntryKind::File, during);
        let resolved = ("Mark resolved", Choice::AsItIs);
        let delete = ("Delete the file", Choice::Delete);
        // A rebase puts my commits on top of the base, which is "ours" to git.
        assert_eq!(
            offers(Conflict::BothChanged, Some(Kind::Rebase)),
            [("Keep the base's", Choice::Ours), ("Keep my commit's", Choice::Theirs), resolved]
        );
        assert_eq!(
            offers(Conflict::BothAdded, Some(Kind::Merge)),
            [("Keep mine", Choice::Ours), ("Keep theirs", Choice::Theirs), resolved]
        );
        let kept = [("Keep the file", Choice::AsItIs), delete];
        assert_eq!(offers(Conflict::DeletedHere, Some(Kind::Merge)), kept);
        assert_eq!(offers(Conflict::DeletedThere, None), kept);
        assert_eq!(offers(Conflict::BothDeleted, None), [resolved, delete]);
        let module = choices(Conflict::BothChanged, EntryKind::Submodule, None);
        assert_eq!(module, [resolved]);
        let said = |during| conflict_text(Conflict::DeletedHere, during);
        assert_eq!(said(Some(Kind::Merge)), "Deleted here");
        assert_eq!(said(Some(Kind::Rebase)), "Deleted in the base");
    }
}
