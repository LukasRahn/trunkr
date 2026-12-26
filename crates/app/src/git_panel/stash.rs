//! Changes put aside and brought back: "Stash all changes" and "Stashes" in the menu. git keeps one
//! list for all worktrees of a repository ([`trunkr_git::stash`]).

use gpui::{Context, WeakEntity, Window};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::sftp::visible_name;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::stash::{Back, Stash};
use trunkr_ui::{MenuItem, mono_ms};

use super::changes::Later;
use super::{GitPanel, Job, Shows};
use crate::workspace::{Message, git_on, say};

const SHARED: &str = "Shared by all worktrees of this repository";
const CHANGES: &str = "This changes its files.";

impl GitPanel {
    /// Puts all changes of the checkout on screen aside.
    pub(super) fn stash_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        self.past_agent(&at, CHANGES, "Stash anyway", window, cx, |this, window, cx| {
            let Some(at) = this.may_change(window, cx) else { return };
            let Some(shown) = this.open().map(|open| open.changes.clone()) else { return };
            let began = mono_ms();
            let work = move |git: &Git, at: &RepoAt| git.stash(at, &shown);
            let job = Job::new(Shows::Line, "Stashing\u{2026}");
            this.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
                Ok(()) => this.worked("Stash", "Stashed", began, here, window, cx),
                Err(why) => this.failed("Stash", why, here, window, cx),
            });
        });
    }

    fn unstash(&mut self, at: RepoAt, stash: Stash, window: &mut Window, cx: &mut Context<Self>) {
        if !self.still_at(&at, window, cx) || self.may_change(window, cx).is_none() {
            return;
        }
        let yes = "Bring back anyway";
        self.past_agent(&at, CHANGES, yes, window, cx, |this, window, cx| {
            let Some(at) = this.may_change(window, cx) else { return };
            let began = mono_ms();
            let work = move |git: &Git, at: &RepoAt| git.unstash(at, &stash);
            let job = Job::new(Shows::Line, "Bringing back\u{2026}");
            this.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
                Ok(Back::Done) => this.worked("Stash", "Brought back", began, here, window, cx),
                Ok(Back::Conflicts) => {
                    let why = "Brought back with conflicts. The stash is kept".to_owned();
                    this.failed("Stash", why, here, window, cx)
                }
                Err(why) => this.failed("Stash", why, here, window, cx),
            });
        });
    }

    /// Takes a stash off the list; the message has Undo.
    fn drop_stash(
        &mut self,
        at: RepoAt,
        stash: Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (label, back) = (label(&stash), at.clone());
        let work = {
            let stash = stash.clone();
            move |git: &Git, at: &RepoAt| git.drop_stash(at, &stash)
        };
        self.run(at, Job::quiet(), window, cx, work, move |this, done, here, window, cx| {
            if let Err(why) = done {
                return this.failed("Drop stash", why, here, window, cx);
            }
            let panel = cx.weak_entity();
            let undo =
                Message::news("Dropped a stash", label).action("Undo", move |_, window, cx| {
                    let stash = stash.clone();
                    let keep = Later::Do(Box::new(move |this, at, window, cx| {
                        this.keep_stash(at, stash, window, cx)
                    }));
                    let _ = panel.update(cx, |this, cx| this.start(back.clone(), keep, window, cx));
                });
            say(window, cx, undo);
        });
    }

    fn keep_stash(
        &mut self,
        at: RepoAt,
        stash: Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = move |git: &Git, at: &RepoAt| git.keep_stash(at, &stash);
        self.run(at, Job::quiet(), window, cx, work, |_, done, _, window, cx| match done {
            Ok(()) => trunkr_ui::flash(window, cx, "The stash is back in the list"),
            Err(why) => say(window, cx, Message::failed("Undo", why)),
        });
    }

    /// "Stashes ▸": a click brings one back, its × drops it.
    pub(super) fn stashes_menu(&self, cx: &mut Context<Self>) -> Option<MenuItem> {
        let at = self.open()?.at.clone();
        let this = cx.weak_entity();
        Some(MenuItem::submenu_lazy("Stashes", move |menu, window, cx| {
            let (git, on) = (git_on(&at.disk, cx), at.clone());
            let stashes = cx.background_executor().spawn(async move { git.stashes(&on) });
            let (this, at) = (this.clone(), at.clone());
            window
                .spawn(cx, async move |cx| {
                    let stashes = stashes.await;
                    let _ = cx.update(|window, cx| match stashes {
                        Ok(stashes) => menu.ready(rows(stashes, &at, &this), window, cx),
                        Err(why) => menu.failed(why, window, cx),
                    });
                })
                .detach();
        }))
    }
}

/// What a stash is called: "app.rs and 2 more" of `On main: app.rs and 2 more`. One made without a
/// name is called after the commit it was made at, which says nothing about what is in it.
fn label(stash: &Stash) -> String {
    let text = visible_name(&stash.text);
    let name = match text.split_once(": ") {
        Some((on, _)) if on.starts_with("WIP on ") => on,
        Some((on, name)) if on.starts_with("On ") => name,
        _ => &text,
    };
    if name.trim().is_empty() { "Without a name".into() } else { name.to_owned() }
}

fn rows(stashes: Vec<Stash>, at: &RepoAt, this: &WeakEntity<GitPanel>) -> Vec<MenuItem> {
    if stashes.is_empty() {
        return vec![MenuItem::item("Nothing is stashed", |_, _| {}).disabled()];
    }
    let row = |stash: Stash| {
        let when = u64::try_from(stash.when).unwrap_or(0) * 1000;
        let (back, drop) = ((this.clone(), stash.clone()), (this.clone(), stash.clone()));
        let (on, at) = (at.clone(), at.clone());
        MenuItem::item(label(&stash), move |window, cx| {
            let ((this, stash), at) = (back.clone(), on.clone());
            let _ = this.update(cx, |this, cx| this.unstash(at, stash, window, cx));
        })
        .right(age(when, epoch_now_ms()).unwrap_or_default())
        .tip(format!("{}\n{SHARED}", visible_name(&stash.text)))
        .removable(move |window, cx| {
            let ((this, stash), at) = (drop.clone(), at.clone());
            let later = Later::Do(Box::new(move |this: &mut GitPanel, at, window, cx| {
                this.drop_stash(at, stash, window, cx)
            }));
            let _ = this.update(cx, |this, cx| this.start(at, later, window, cx));
        })
    };
    std::iter::once(MenuItem::Caption("Bring back".into()))
        .chain(stashes.into_iter().map(row))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stash_is_called_by_what_is_in_it() {
        let called =
            |text: &str| label(&Stash { id: String::new(), place: 0, when: 0, text: text.into() });
        assert_eq!(called("On main: app.rs and 2 more"), "app.rs and 2 more");
        assert_eq!(called("On main: fix: the login"), "fix: the login");
        assert_eq!(called("WIP on feat/x: 1a2b3c4 Add the form"), "WIP on feat/x");
        assert_eq!(called("autostash"), "autostash");
        assert_eq!(called(""), "Without a name");
    }
}
