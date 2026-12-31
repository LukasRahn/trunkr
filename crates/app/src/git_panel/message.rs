//! The message of the next commit: its field, the last commit that is changed instead of a new one
//! being made, and what becomes of the text once it was committed or the commit is taken back.

use gpui::{Context, Div, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_git::graph::Oid;
use trunkr_git::service::{Git, RepoAt};
use trunkr_ui::{ChoiceKind, DialogOptions, MenuItem};

use super::{Asked, GitPanel, Job, Open, Part, Shows};
use crate::icons;
use crate::workspace::git_on;

/// The room under the text for "Write", and what is left of it where that is not: the field is as
/// high with it as without.
pub(super) const FOOT: f32 = 26.0;
pub(super) const NO_FOOT: f32 = 8.0;

impl GitPanel {
    pub(super) fn is_amending(&self) -> bool {
        self.draft().is_some_and(|draft| draft.amend.is_some())
    }

    /// A commit was made of `text`: the field is free for the next one.
    pub(super) fn after_commit(
        &mut self,
        at: &RepoAt,
        text: &str,
        here: bool,
        cx: &mut Context<Self>,
    ) {
        let key = at.key();
        if let Some(ticks) = self.ticks.get_mut(&key) {
            ticks.committed();
        }
        let draft = self.drafts.entry(key).or_default();
        draft.amend = None;
        draft.filled = None;
        // What was typed meanwhile is the next one's.
        if draft.text == text {
            draft.text.clear();
        }
        if here {
            self.committed = true;
            self.show_draft(cx);
        }
    }

    /// "Change last commit" for a menu.
    pub(super) fn amend_item(&self, open: &Open, cx: &Context<Self>) -> MenuItem {
        let (this, at) = (cx.weak_entity(), open.at.clone());
        let item = MenuItem::item("Change last commit", move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.start_amend(window, cx)
                }
            });
        });
        let amending = self.is_amending();
        let item = item
            .icon(icons::PENCIL)
            .tip("Its message, and more files into it. git calls this amend");
        let why_not = match &open.operation {
            Some(operation) => Some(operation.kind.finish_first()),
            None if open.changes.status.oid.is_empty() => Some("No commit yet"),
            None => None,
        };
        match why_not {
            Some(why) => item.disabled().tip(why),
            None if amending => item.current(true).inert(),
            None => item,
        }
    }

    /// The next commit takes the place of the last one, which has its message in the field until
    /// then.
    fn start_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let (at, head) = (open.at.clone(), open.changes.status.oid.clone());
        if !open.standing.is_pushed() {
            return self.fill_amend(at, head, window, cx);
        }
        let this = cx.weak_entity();
        let (title, body) = ("Change a pushed commit?", "The next push has to overwrite it.");
        let yes = ("Change it", ChoiceKind::Primary);
        let question = DialogOptions::yes_no(title, body, yes, "Cancel");
        self.ask(question, window, cx, move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| this.fill_amend(at, head, window, cx));
            }
        });
    }

    fn fill_amend(
        &mut self,
        at: RepoAt,
        head: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_writing(&at.key());
        let (git, on) = (git_on(&at.disk, cx), at.clone());
        let message = cx.background_executor().spawn(async move { git.last_message(&on) });
        cx.spawn_in(window, async move |this, cx| {
            let message = message.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let still =
                    |open: &Open| open.at.key() == at.key() && open.changes.status.oid == head;
                // Another checkout was chosen, or an agent committed.
                if !this.open().is_some_and(still) {
                    return;
                }
                let message = match message {
                    Ok(message) => message,
                    Err(why) => return this.failed("Change last commit", why, true, window, cx),
                };
                this.stop_writing(&at.key());
                let draft = this.drafts.entry(at.key()).or_default();
                draft.amend = Some(head);
                if draft.text.trim().is_empty() {
                    draft.text = message.clone();
                    draft.filled = Some(message);
                }
                this.show_part(Part::Changes, cx);
                this.wants_keys = true;
                this.show_draft(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn stop_amend(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.key() else { return };
        if let Some(draft) = self.drafts.get_mut(&key) {
            draft.amend = None;
            draft.unfill();
        }
        self.show_draft(cx);
        cx.notify();
    }

    /// Takes the last commit back while it is only here: its changes stay, and its message comes into
    /// the field.
    pub(super) fn undo_commit(&mut self, id: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        let (title, what) = ("Undo the last commit?", "Its changes stay.");
        self.past_agent(
            &at,
            Asked { title, what, yes: "Undo" },
            window,
            cx,
            move |this, window, cx| {
                let Some(at) = this.may_change(window, cx) else { return };
                let key = at.key();
                this.stop_writing(&key);
                let work = move |git: &Git, at: &RepoAt| git.undo_commit(at, id);
                let job = Job::new(Shows::Late, "Undoing\u{2026}");
                this.run(
                    at,
                    job,
                    window,
                    cx,
                    work,
                    move |this, done, here, window, cx| match done {
                        Ok(message) => {
                            if here {
                                // Undo in the field brings back what stood there.
                                this.message.update(cx, |area, cx| area.replace_text(&message, cx));
                            } else {
                                let draft = this.drafts.entry(key).or_default();
                                if draft.text.trim().is_empty() {
                                    draft.text = message;
                                }
                            }
                            this.worked(
                                "Undo",
                                "Took the commit back. Its changes are here",
                                here,
                                window,
                                cx,
                            )
                        }
                        Err(why) => this.failed("Undo", why, here, window, cx),
                    },
                );
            },
        );
    }

    /// The keyboard in the message, for Ctrl+K's Commit: once there is something to commit, as far as
    /// a look right now says.
    pub fn write_message(&mut self, cx: &mut Context<Self>) {
        self.show_part(Part::Changes, cx);
        self.wants_keys = true;
        self.look_again(cx);
        cx.notify();
    }

    pub(super) fn render_message(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let write = self.render_write(open, t, cx);
        // Its room stays while nothing is ticked.
        let room = write.is_some() || self.has_writer(open, cx);
        let foot = if room { (FOOT, 1) } else { (NO_FOOT, 2) };
        self.message.update(cx, |area, _| area.set_foot(foot.0, foot.1));
        let write = write.map(|write| {
            super::keeps_keys(div()).absolute().right(px(6.0)).bottom(px(6.0)).child(write)
        });
        div().flex_none().px(px(tokens::SPACE_MD)).pb(px(tokens::SPACE_SM)).child(
            div()
                .relative()
                .debug_selector(|| "git-message".into())
                .child(self.message.clone())
                .children(write),
        )
    }
}
