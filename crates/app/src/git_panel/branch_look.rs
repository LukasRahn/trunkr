//! "All of this branch": how much the branch checked out changed against the one it goes to, for the
//! row under the changes and in the part "Pull request", and the way from there to all of it in one
//! document ([`super::whole`]).
//!
//! It is read behind the changes, which are there first, and as often as they are.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{AnyElement, Context, WeakEntity, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::Changes;
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::whole::{Base, WholeFile, WholeFiles};
use trunkr_ui::{Pressed, Tip, cut_text, hsla, pressable, rpx};

use super::changes::grouped;
use super::whole::{Of, Seen, dot, sums};
use super::{GitPanel, State, notes};
use crate::icons;
use crate::workspace::side_panel::DocEvent;

/// So many large files that were looked at are read each time to see whether they changed since.
const LARGE: usize = 20;

/// What a branch changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AllOf {
    pub(super) branch: String,
    pub(super) base: Base,
    pub(super) files: Arc<WholeFiles>,
    /// How many files were looked at and are as they were then, and how many changed since.
    seen: usize,
    since: usize,
}

/// What it is read by.
pub(super) struct Ask {
    at: RepoAt,
    branch: String,
    changes: Arc<Changes>,
    /// The ref its pull request goes to, where it has one.
    against: Option<String>,
    looks: HashMap<String, u64>,
}

impl Ask {
    /// `None`: there is nothing it could be compared with.
    pub(super) fn read(self, git: &Git, watch: &Watch) -> Result<Option<AllOf>, String> {
        let Ask { at, branch, changes, against, looks } = self;
        if watch.cancelled() {
            return Err("Cancelled".into());
        }
        let Some(base) = git.base_of(&at, Some(&branch), against.as_deref())? else {
            return Ok(None);
        };
        let files = Arc::new(git.files_since(&at, &base.from, &changes, watch)?);
        let looked = files.files.iter().filter(|file| looks.contains_key(&file.entry.path));
        let looked: Vec<WholeFile> = looked.cloned().collect();
        let read = git.read_all(&at, &looked, watch);
        let (mut seen, mut since, mut more) = (0, 0, LARGE);
        for (file, read) in looked.iter().zip(read) {
            let read = read.or_else(|| {
                more = more.checked_sub(1)?;
                Some(git.read_one(&at, file, watch))
            });
            match read {
                Some(Ok(read)) if looks.get(&file.entry.path) != Some(&read.seal) => since += 1,
                // Nobody knows better.
                Some(Ok(_)) | None => seen += 1,
                Some(Err(_)) => {}
            }
        }
        Ok(Some(AllOf { branch, base, files, seen, since }))
    }
}

impl GitPanel {
    /// What to read of the branch on screen.
    pub(super) fn ask_all_of(&self, cx: &mut Context<Self>) -> Option<Ask> {
        let open = self.open()?;
        let branch = open.changes.status.branch.clone()?;
        let (at, changes) = (open.at.clone(), open.changes.clone());
        let looks = notes::all(cx).looked.of(&at.key(), &branch);
        let against = self.pulls.read(cx).goes_to();
        Some(Ask { at, branch, changes, against, looks })
    }

    /// Shows what was read, in the document too where that is open.
    pub(super) fn take_all_of(
        &mut self,
        all: Result<Option<AllOf>, String>,
        cx: &mut Context<Self>,
    ) {
        let wanted = std::mem::take(&mut self.wants_all);
        let State::Open(open) = &mut self.state else { return };
        let all = match all {
            Ok(all) => all,
            Err(why) if wanted => return self.say_trouble(why, cx),
            // git did not say this time: what it said last.
            Err(_) => return,
        };
        let other = open.all != all;
        open.all = all.clone();
        let shows = self.doc.read(cx).shows_branch().is_some();
        match all {
            Some(_) if wanted => self.open_all_of(cx),
            Some(all) if shows => {
                let (at, of) = (open.at.clone(), of(&all));
                let (title, tip) = of.named();
                self.doc.update(cx, |doc, cx| doc.open_whole(at, of, Some(all.files), cx));
                cx.emit(DocEvent::Open { title, tip, unsaved: false, front: false });
            }
            None if shows => self.close_diff(cx),
            None if wanted => self.say_trouble(NO_BASE, cx),
            _ => {}
        }
        if other {
            cx.notify();
        }
    }

    /// All that the branch on screen changed, in front of the panes.
    pub(super) fn open_all_of(&mut self, cx: &mut Context<Self>) {
        let Some((at, all)) = self.open().and_then(|open| Some((&open.at, open.all.as_ref()?)))
        else {
            return;
        };
        let (at, of, files) = (at.clone(), of(all), all.files.clone());
        self.show_whole(at, of, Some(files), cx);
    }

    /// Ctrl+K asked for it, and the changes were looked at: as soon as it was read as well.
    pub(super) fn want_all_of(&mut self, cx: &mut Context<Self>) {
        self.wants_all = self.open().is_some_and(|open| open.all.is_none());
        self.open_all_of(cx);
    }

    /// The row that leads to it. `None`: the branch changed nothing, or there is nothing to compare
    /// it with. `id`: where it stands.
    pub(super) fn render_all_of(
        &self,
        id: &'static str,
        this: WeakEntity<Self>,
        t: &ChromeTheme,
        cx: &gpui::App,
    ) -> Option<AnyElement> {
        let all = self.open()?.all.as_ref()?;
        let count = all.files.files.len();
        if count == 0 {
            return None;
        }
        // The document knows it a moment earlier.
        let shown = self.doc.read(cx).shows_branch().and_then(|whole| whole.looks());
        let (seen, since) = shown.unwrap_or((all.seen, all.since));
        let (added, removed) = all.files.lines();
        let files = match (seen + since, count) {
            (0, 1) => "1 file".to_owned(),
            (0, n) => format!("{} files", grouped(n)),
            (_, n) => format!("{} of {}", grouped(seen), grouped(n)),
        };
        let end = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .children((since > 0).then(|| dot(t)))
            .child(files)
            .child(sums(added as usize, removed as usize, t));
        let mark = icons::icon(icons::GIT_DIFF, 14.0).text_color(hsla(t.text_dim));
        let open = self.doc.read(cx).shows_branch().is_some();
        let row = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_SM))
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .map(|d| match open {
                true => d.bg(hsla(t.bg_active)),
                false => d.hover(|s| s.bg(hsla(t.hover))),
            })
            .child(div().flex().flex_none().justify_center().w(px(16.0)).child(mark))
            .child(cut_text((id, 1u32), "All of this branch").flex_1())
            .child(end);
        let press = move |_: &Pressed, _: &mut gpui::Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |this, cx| this.open_all_of(cx));
        };
        let against = visible_name(&all.base.name);
        let tip = match (seen, since) {
            (0, 0) => format!("All that changed against {against}, committed or not"),
            (_, 0) => format!("{seen} of {count} files looked at, against {against}"),
            _ => format!("{seen} of {count} files looked at, {since} changed since"),
        };
        let row = pressable(id, row, tokens::RADIUS_SM, press);
        Some(Tip::new((id, 2u32), tip, row).into_any_element())
    }
}

/// Why there is nothing to show.
const NO_BASE: &str = "No other branch to compare this one with";

fn of(all: &AllOf) -> Of {
    Of::Branch { branch: all.branch.clone(), base: all.base.clone() }
}

impl super::whole::Whole {
    /// How many files were looked at, and how many of these changed since. `None`: not read yet.
    fn looks(&self) -> Option<(usize, usize)> {
        let since = self.files.iter().filter(|file| file.seen() == Seen::Changed).count();
        self.is_known().then(|| (self.seen(), since))
    }
}

#[cfg(test)]
impl GitPanel {
    /// What the row says: how many files, the lines, how many were looked at and changed since.
    pub(crate) fn all_of_says(&self) -> Option<String> {
        let all = self.open()?.all.as_ref()?;
        let ((added, removed), count) = (all.files.lines(), all.files.files.len());
        let (seen, since, base) = (all.seen, all.since, &all.base.name);
        Some(format!("{base}: {count} files +{added} -{removed}, {seen} seen, {since} since"))
    }
}
