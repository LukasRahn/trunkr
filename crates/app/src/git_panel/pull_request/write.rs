//! "Write" in the form of a new pull request: Claude writes its title and text from the commits and
//! all that they change. The fields are the user's all the same: Undo brings back what stood there.

use trunkr_ui::Tip;

use super::*;
use crate::git_panel::{CANCELLED, write};

/// What is being written, and for which branch.
pub(super) struct Writing {
    key: Key,
    watch: Watch,
}

impl PullRequests {
    fn is_writing(&self) -> bool {
        self.writing.as_ref().map(|writing| &writing.key) == self.key().as_ref()
            && self.writing.is_some()
    }

    /// The one that is written is no use any more.
    pub(super) fn stop_writing(&mut self) {
        if let Some(writing) = self.writing.take() {
            writing.watch.cancel();
        }
    }

    /// The button: it begins, or ends what it began.
    fn press_write(&mut self, cx: &mut Context<Self>) {
        let was_here = self.is_writing();
        self.stop_writing();
        cx.notify();
        let ask = self.here.as_ref().and_then(Here::ask).filter(|_| !was_here);
        let (Some(ask), Some(key), Some(panel)) = (ask, self.key(), self.panel.upgrade()) else {
            return;
        };
        let Some(kept) = self.now() else { return };
        let (Some(blank), Some(form)) = (kept.blank(), &kept.form) else { return };
        let (remote, base) = (blank.base.remote.clone(), form.new.base.clone());
        cx.emit(PullOut::Begins);
        let writer = match panel.read(cx).writer(cx) {
            Ok(writer) => writer,
            Err(why) => return cx.emit(PullOut::Failed { what: "Write", why, here: true }),
        };
        let watch = Watch::default();
        self.writing = Some(Writing { key: key.clone(), watch: watch.clone() });
        let (git, own) = (git_on(&ask.at.disk, cx), watch.clone());
        let written = cx.background_executor().spawn(async move {
            let branch = ask.standing.branch.as_deref().unwrap_or_default();
            let brief = git.pull_brief(&ask.at, &remote, &base, branch, &own)?;
            writer(&brief, &own)
        });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            let _ = this.update(cx, |this, cx| {
                if watch.cancelled() {
                    return;
                }
                this.writing = None;
                cx.notify();
                let here = this.key().as_ref() == Some(&key);
                match written {
                    Ok(text) => this.take_written(&key, &text, cx),
                    Err(why) if why == CANCELLED || !here => {}
                    Err(why) => cx.emit(PullOut::Failed { what: "Write", why, here }),
                }
            });
        })
        .detach();
    }

    fn take_written(&mut self, key: &Key, written: &str, cx: &mut Context<Self>) {
        let (title, text) = written.split_once("\n\n").unwrap_or((written, ""));
        if self.key().as_ref() == Some(key) {
            if self.now().is_some_and(|kept| kept.blank().is_some()) {
                self.title.update(cx, |field, cx| field.replace_text(title, cx));
                self.text.update(cx, |area, cx| area.replace_text(text, cx));
            }
            return;
        }
        // Another branch is on screen by now. What the user wrote there themselves stays.
        let form = self.kept.get_mut(key).and_then(|kept| kept.form.as_mut());
        if let Some(form) = form.filter(|form| !form.own) {
            (form.new.title, form.new.text, form.own) = (title.into(), text.into(), true);
        }
    }

    /// The button in the text's field. `None`: there is nobody to write, or nothing to write about.
    pub(super) fn render_write(
        &self,
        here: &Here,
        blank: &Blank,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        let writes = self.is_writing();
        let there = here.at.disk == Disk::Here && write::is_there(cx);
        // What it is compared with was never fetched, or has all of it.
        let some = blank.proposal.commits.is_some_and(|count| count > 0);
        if !writes && !(there && some) {
            return None;
        }
        let press = cx.listener(|this, _: &Pressed, _, cx| this.press_write(cx));
        let tip = "Claude writes the title and the description from the commits";
        Some(write::button("pull-write", writes, tip, t, press, cx))
    }
}
