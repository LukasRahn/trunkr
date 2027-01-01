//! "To push": the commits that go with the next push, under the files, each open to what is in it. The
//! newest one can be taken back. Without a remote it is "Last commit".

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, KeyDownEvent, MouseButton, MouseDownEvent, SharedString, Stateful,
    div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::sftp::visible_name;
use trunkr_git::history::Commit;
use trunkr_ui::{Pressed, Tip, cut_text, hsla, pressable, rpx};

use super::changes::grouped;
use super::next::{Word, word_button};
use super::{GitPanel, Open, Part, keeps_keys};
use crate::list_keys::{asks_for_menu, off_row};
use crate::workspace::onboarding::probe;

/// How many show under the files, and where there are none.
const BESIDE_FILES: usize = 3;
const ALONE: usize = 12;

/// Which of `count` commits show, and how many more there are. One more is no more.
fn shown(listed: usize, count: usize, clean: bool) -> (usize, usize) {
    let most = if clean { ALONE } else { BESIDE_FILES };
    let show = if count <= most + 1 { count } else { most };
    let show = show.min(listed);
    (show, count - show)
}

impl GitPanel {
    pub(super) fn render_to_push(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let unpushed = &open.unpushed;
        let (show, more) = shown(unpushed.commits.len(), unpushed.count, open.is_clean());
        let all = self.render_all_of("git-all-of-branch", cx.weak_entity(), t, cx);
        let list = keeps_keys(div()).flex_none();
        let list = list.px(px(tokens::SPACE_XS)).pb(px(tokens::SPACE_SM));
        if show == 0 {
            return all.map(|all| list.child(all));
        }
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim));
        let count = || div().text_color(hsla(t.text_faint)).child(grouped(unpushed.count));
        let head = match open.standing.has_remote() {
            true => head.child("To push").child(count()),
            false => head.child("Last commit"),
        };
        let undo = unpushed.can_undo() && open.operation.is_none() && !self.is_amending();
        // The line over them takes the newest one back already.
        let offered = self.word.as_ref().and_then(Word::takes_back);
        let undo =
            undo && (offered.is_none() || offered != unpushed.commits.first().map(|it| it.id));
        let rows = unpushed.commits.iter().take(show).enumerate();
        let rows = rows.map(|(at, commit)| self.render_commit(at, commit, at == 0 && undo, t, cx));
        let rows: Vec<AnyElement> = rows.collect();
        let rest = (more > 0).then(|| {
            let row = row("git-to-push-more", t)
                .text_color(hsla(t.text_dim))
                .child(div().w(px(MARK)))
                .child(format!("{} more", grouped(more)));
            let show = cx.listener(|this, _: &Pressed, _, cx| this.show_part(Part::History, cx));
            pressable("git-to-push-more", row, tokens::RADIUS_SM, show)
        });
        let list = list.debug_selector(|| "git-to-push".into());
        // It is no commit more: a little air says so.
        let all = all.map(|all| div().pt(px(tokens::SPACE_SM)).child(all));
        Some(list.child(head).children(rows).children(rest).children(all))
    }

    fn render_commit(
        &self,
        at: usize,
        commit: &Commit,
        undo: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ring =
            div().size(px(8.0)).rounded_full().border(px(1.5)).border_color(hsla(t.text_dim));
        let mark = div().flex().flex_none().justify_center().w(px(MARK)).child(ring);
        let when = u64::try_from(commit.when).unwrap_or(0) * 1000;
        let when = age(when, epoch_now_ms()).unwrap_or_default();
        let when = div()
            .flex_none()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(when);
        let id = commit.id;
        let undo = undo.then(|| {
            let press = cx.listener(move |this, _: &Pressed, window, cx| {
                // Not the row's press too.
                cx.stop_propagation();
                this.undo_commit(id, window, cx)
            });
            let tip = "Takes the commit back. Its changes and its message stay";
            let button = word_button("git-undo-commit", "Undo", t, press);
            // Its word stands at the row's edge.
            Tip::new("git-undo-commit-tip", tip, button).flex_none().mr(px(-6.0))
        });
        let subject = cut_text(("git-to-push", at), visible_name(&commit.subject));
        // A press shows what is in it, a right-click what can be done with it.
        let (own, menu, by_key) = (commit.clone(), commit.clone(), commit.clone());
        let show = cx.listener(move |this, _: &Pressed, _, cx| {
            if let Some(at) = this.open().map(|open| open.at.clone()) {
                this.show_commit(at, &own, cx)
            }
        });
        let drawn = Rc::default();
        let shows = self.doc.read(cx).shows_commit() == Some(id);
        let id = SharedString::from(format!("git-to-push-{at}"));
        let line = row(id.clone(), t)
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .when(shows, |row| row.bg(hsla(t.bg_active)))
            .child(mark)
            .child(subject.flex_1().min_w(px(0.0)))
            .child(when)
            .children(undo)
            .child(probe(&drawn))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.unpushed_menu(menu.clone(), e.position, window, cx)
                }),
            )
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if asks_for_menu(e) {
                    this.unpushed_menu(by_key.clone(), off_row(&drawn), window, cx);
                    cx.stop_propagation();
                }
            }));
        pressable(id, line, tokens::RADIUS_SM, show).into_any_element()
    }
}

/// The room of a commit's ring: as wide as a tick.
const MARK: f32 = 16.0;

/// A row that is pressed.
fn row(id: impl Into<SharedString>, t: &ChromeTheme) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .relative()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(tokens::SIDE_ROW_H))
        .px(px(tokens::SPACE_SM))
        .rounded(rpx(tokens::RADIUS_SM))
        .hover(|s| s.bg(hsla(t.hover)))
}

#[cfg(test)]
mod tests {
    use super::shown;

    #[test]
    fn a_long_list_of_commits_ends_in_how_many_more_there_are() {
        assert_eq!(shown(0, 0, false), (0, 0));
        assert_eq!(shown(2, 2, false), (2, 0));
        // A row that says "1 more" takes the room of that one.
        assert_eq!(shown(4, 4, false), (4, 0));
        assert_eq!(shown(5, 5, false), (3, 2));
        assert_eq!(shown(20, 140, false), (3, 137));
        assert_eq!(shown(20, 140, true), (12, 128));
    }
}
