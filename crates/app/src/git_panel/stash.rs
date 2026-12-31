//! Changes put aside and brought back: "Put aside for later" and "Bring back" in the menus. git calls
//! that a stash, and keeps one list for all worktrees of a repository ([`trunkr_git::stash`]).

use gpui::{Context, WeakEntity, Window};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::sftp::visible_name;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::stash::{Back, Stash};
use trunkr_ui::MenuItem;

use super::changes::Later;
use super::next::Offer;
use super::whole::Of;
use super::{Asked, GitPanel, Job, Open, Shows};
use crate::icons;
use crate::workspace::{Message, git_on, say};

const SHARED: &str = "A stash, shared by all worktrees of this repository";
const CHANGES: &str = "It changes files.";

/// The step's name where it is said away from the tab.
const ASIDE: &str = "Put aside";

impl GitPanel {
    /// "Put aside for later" for a menu.
    pub(super) fn aside_item(&self, open: &Open, cx: &Context<Self>) -> MenuItem {
        let (this, at) = (cx.weak_entity(), open.at.clone());
        let item = MenuItem::item("Put aside for later", move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.put_aside(window, cx)
                }
            });
        });
        let why_not = match open.in_the_way() {
            None if open.is_clean() => Some("There is nothing to put aside"),
            None if open.changes.status.oid.is_empty() => Some("No commit yet"),
            why => why,
        };
        let item = item.icon(icons::GIT_ASIDE);
        match why_not {
            Some(why) => item.disabled().tip(why),
            None => item.tip("All changes, until you bring them back. git calls this a stash"),
        }
    }

    /// Puts all changes of the checkout on screen aside.
    fn put_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        let title = "Put the changes aside?";
        self.past_agent(
            &at,
            Asked { title, what: CHANGES, yes: ASIDE },
            window,
            cx,
            |this, window, cx| {
                let Some(at) = this.may_change(window, cx) else { return };
                let Some(shown) = this.open().map(|open| open.changes.clone()) else { return };
                let work = move |git: &Git, at: &RepoAt| git.stash(at, &shown);
                let on = at.clone();
                let job = Job::new(Shows::Line, "Putting aside\u{2026}");
                this.run(
                    at,
                    job,
                    window,
                    cx,
                    work,
                    move |this, done, here, window, cx| match done {
                        Ok(Some(stash)) if here && this.in_panel => {
                            let back =
                                move |this: &mut Self,
                                      window: &mut Window,
                                      cx: &mut Context<Self>| {
                                    this.unstash(on.clone(), stash.clone(), window, cx)
                                };
                            this.say_done(
                                "Put aside for later",
                                Some(Offer::new("Bring back", back)),
                                cx,
                            )
                        }
                        Ok(_) => this.worked(
                            ASIDE,
                            "Bring it back in the \u{22ef} menu",
                            here,
                            window,
                            cx,
                        ),
                        Err(why) => this.failed(ASIDE, why, here, window, cx),
                    },
                );
            },
        );
    }

    /// The files that are put aside in `stash`, with a button that brings them back.
    fn look_into(&mut self, at: RepoAt, stash: Stash, window: &mut Window, cx: &mut Context<Self>) {
        if self.still_at(&at, window, cx) {
            self.show_whole(at, Of::Aside(stash), None, cx);
        }
    }

    /// Brings back what is put aside and shows.
    pub(super) fn bring_back_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((at, stash)) = self.doc.read(cx).shows_aside() {
            self.unstash(at, stash, window, cx);
        }
    }

    fn unstash(&mut self, at: RepoAt, stash: Stash, window: &mut Window, cx: &mut Context<Self>) {
        if !self.still_at(&at, window, cx) || self.may_change(window, cx).is_none() {
            return;
        }
        let title = "Bring the changes back?";
        self.past_agent(
            &at,
            Asked { title, what: CHANGES, yes: "Bring back" },
            window,
            cx,
            |this, window, cx| {
                let Some(at) = this.may_change(window, cx) else { return };
                let id = stash.id.clone();
                let work = move |git: &Git, at: &RepoAt| git.unstash(at, &stash);
                let job = Job::new(Shows::Line, "Bringing back\u{2026}");
                this.run(
                    at,
                    job,
                    window,
                    cx,
                    work,
                    move |this, done, here, window, cx| match done {
                        Ok(Back::Done) => {
                            // It is on the list no more.
                            let shown = this.doc.read(cx).shows_aside();
                            if shown.is_some_and(|(_, shown)| shown.id == id) {
                                this.close_diff(cx);
                            }
                            this.worked("Bring back", "Brought back", here, window, cx)
                        }
                        Ok(Back::Conflicts) => {
                            let why = "Brought back with conflicts. What was put aside is kept"
                                .to_owned();
                            this.failed("Bring back", why, here, window, cx)
                        }
                        Err(why) => this.failed("Bring back", why, here, window, cx),
                    },
                );
            },
        );
    }

    /// Takes a stash off the list, with Undo.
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
                return this.failed("Delete", why, here, window, cx);
            }
            let undo = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                let stash = stash.clone();
                let keep = Later::Do(Box::new(move |this: &mut Self, at, window, cx| {
                    this.keep_stash(at, stash, window, cx)
                }));
                this.start(back.clone(), keep, window, cx)
            };
            if here && this.in_panel {
                return this.say_done(
                    format!("Deleted {label}"),
                    Some(Offer::new("Undo", undo)),
                    cx,
                );
            }
            let panel = cx.weak_entity();
            let message =
                Message::news("Deleted what was put aside", label).sign(crate::icons::TRASH);
            let message = message.action("Undo", move |_, window, cx| {
                let _ = panel.update(cx, |this, cx| undo(this, window, cx));
            });
            say(window, cx, message);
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
        self.run(at, Job::quiet(), window, cx, work, |this, done, here, window, cx| match done {
            Ok(()) => this.worked("Undo", "It is put aside again", here, window, cx),
            Err(why) => this.failed("Undo", why, here, window, cx),
        });
    }

    /// "Bring back… ▸": a click shows what is in one, its × deletes it.
    pub(super) fn stashes_menu(&self, cx: &Context<Self>) -> Option<MenuItem> {
        let at = self.open()?.at.clone();
        let this = cx.weak_entity();
        let list = MenuItem::submenu_lazy("Bring back\u{2026}", move |menu, window, cx| {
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
        });
        Some(list.icon(icons::BRING_BACK))
    }
}

/// What a stash is called: "app.rs and 2 more" of `On main: app.rs and 2 more`. One made without a
/// name is called after the commit it was made at, which says nothing about what is in it.
pub(super) fn label(stash: &Stash) -> String {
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
        return vec![MenuItem::item("Nothing is put aside", |_, _| {}).disabled()];
    }
    let row = |stash: Stash| {
        let when = u64::try_from(stash.when).unwrap_or(0) * 1000;
        let (back, drop) = ((this.clone(), stash.clone()), (this.clone(), stash.clone()));
        let (on, at) = (at.clone(), at.clone());
        MenuItem::item(label(&stash), move |window, cx| {
            let ((this, stash), at) = (back.clone(), on.clone());
            let _ = this.update(cx, |this, cx| this.look_into(at, stash, window, cx));
        })
        .icon(icons::GIT_ASIDE)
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
    stashes.into_iter().map(row).collect()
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
