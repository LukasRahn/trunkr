//! A merge, a rebase or a pick that is open: the bar that says so and takes it on, over or back, and
//! the two sides of a file in conflict.

use gpui::{Context, Div, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Conflict, Entry, EntryKind};
use trunkr_git::discard::Kept;
use trunkr_git::operation::{Choice, Go, Kind, Operation, Resolved};
use trunkr_git::remote::Ended;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_ui::{
    Button, ButtonVariant, ChoiceKind, DialogOptions, MenuFamily, MenuItem, Pressed, Size, Tip,
    cut_text, hsla, menu_anchor, open_dropdown,
};

use super::changes::{Later, NO_NAME, split};
use super::discard::kept_label;
use super::next::Offer;
use super::{GitPanel, Job, Open, Shows, keeps_keys};
use crate::icons;
use crate::workspace::{Message, say};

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

const BRING_BACK: &str = "Bring back";

/// What the question says of the changes `rows`, which go too and are no part of it. None is kept on a
/// server.
fn beside_line(rows: &[Entry], during: Kind, on_disk: bool) -> Option<String> {
    let of = match during {
        Kind::Merge => "the merge",
        Kind::Rebase => "the rebase",
        Kind::Am => "the patches",
        Kind::CherryPick => "the cherry-pick",
        Kind::Revert => "the revert",
    };
    let first = name(rows.first()?);
    let (who, are, go, them) = match rows.len() - 1 {
        0 => (first, "is", "goes", "it"),
        more => (format!("{first} and {more} more"), "are", "go", "them"),
    };
    let back = format!("{go} too. You can bring {them} back for 7 days.");
    let lost = if on_disk { back } else { format!("{are} lost too.") };
    Some(format!("{who} {are} not part of {of} and {lost}"))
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
        let Some(operation) = self.open().and_then(|open| open.operation.as_ref()) else { return };
        let (title, body) = (words(operation.kind).0, "What you resolved so far is lost.");
        self.ask_go(title, body, "Abort", "Keep going", Go::Back, window, cx);
    }

    fn ask_skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        // Nothing of the commit is left to lose.
        if !open.has_changes() {
            return self.go(Go::Over, window, cx);
        }
        let body = "Its changes are left out.";
        self.ask_go("Skip this commit?", body, "Skip", "Cancel", Go::Over, window, cx);
    }

    /// Looks what else would go, which the question names, and asks.
    #[allow(clippy::too_many_arguments)]
    fn ask_go(
        &mut self,
        title: &'static str,
        body: &'static str,
        yes: &'static str,
        no: &'static str,
        how: Go,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        let Some(operation) = self.open().and_then(|open| open.operation.clone()) else { return };
        let (kind, epoch, on_disk) = (operation.kind, self.epoch, at.disk == Disk::Here);
        let job = Job::new(Shows::Late, "Looking\u{2026}");
        let work = move |git: &Git, at: &RepoAt| git.beside(at, &operation, how);
        self.run(at, job, window, cx, work, move |this, beside, _, window, cx| {
            if this.epoch != epoch {
                return;
            }
            let beside = match beside {
                Ok(beside) => beside,
                Err(why) => return this.failed(words(kind).1, why, true, window, cx),
            };
            let agent =
                how == Go::Back && this.open().is_some_and(|open| this.agent_works(&open.at, cx));
            let agent = agent.then(|| "An agent is working here.".to_owned());
            let body = [Some(body.to_owned()), beside_line(&beside, kind, on_disk), agent];
            let body = body.into_iter().flatten().collect::<Vec<_>>().join(" ");
            this.ask_sure(title, body, yes, no, how, window, cx);
        });
    }

    /// Asks, and goes on only while it is still at the same step.
    #[allow(clippy::too_many_arguments)]
    fn ask_sure(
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
        let back = at.clone();
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok((Ended::Done, Some(kept))) => {
                this.say_kept(what, said, back, kept, here, window, cx)
            }
            done => this.ended(what, said, done.map(|(ended, _)| ended), here, window, cx),
        });
    }

    /// Says that it is over, and what went with it can be brought back.
    #[allow(clippy::too_many_arguments)]
    fn say_kept(
        &mut self,
        what: &'static str,
        said: &'static str,
        at: RepoAt,
        kept: Kept,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = format!("{said}. Kept {}", kept_label(&kept));
        let back = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let undo = Later::Undo { id: kept.id.clone(), first: kept.first.clone() };
            this.start(at.clone(), undo, window, cx)
        };
        if here && self.in_panel {
            return self.say_done(line, Some(Offer::new(BRING_BACK, back)), cx);
        }
        let panel = cx.weak_entity();
        let message = Message::news(what, line).action(BRING_BACK, move |_, window, cx| {
            let _ = panel.update(cx, |this, cx| back(this, window, cx));
        });
        say(window, cx, message)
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
