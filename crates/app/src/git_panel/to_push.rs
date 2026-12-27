//! "To push": the commits that go with the next push, under the files. The newest one can be taken
//! back. Without a remote it is "Last commit".

use gpui::{Context, Div, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::sftp::visible_name;
use trunkr_git::history::Commit;
use trunkr_ui::{Pressed, Tip, cut_text, hsla, pressable, rpx};

use super::changes::grouped;
use super::next::word_button;
use super::{GitPanel, Open, Part, keeps_keys};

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
        if show == 0 {
            return None;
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
        let rows = unpushed.commits.iter().take(show).enumerate();
        let rows = rows.map(|(at, commit)| self.render_commit(at, commit, at == 0 && undo, t, cx));
        let rows: Vec<Div> = rows.collect();
        let rest = (more > 0).then(|| {
            let row = row("git-to-push-more", t)
                .text_color(hsla(t.text_dim))
                .child(div().w(px(MARK)))
                .child(format!("{} more", grouped(more)));
            let show = cx.listener(|this, _: &Pressed, _, cx| this.show_part(Part::History, cx));
            pressable("git-to-push-more", row, tokens::RADIUS_SM, show)
        });
        let list = keeps_keys(div()).debug_selector(|| "git-to-push".into()).flex_none();
        let list = list.px(px(tokens::SPACE_XS)).pb(px(tokens::SPACE_SM));
        Some(list.child(head).children(rows).children(rest))
    }

    fn render_commit(
        &self,
        at: usize,
        commit: &Commit,
        undo: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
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
            let press =
                cx.listener(move |this, _: &Pressed, window, cx| this.undo_commit(id, window, cx));
            let tip = "Takes the commit back. Its changes and its message stay";
            let button = word_button("git-undo-commit", "Undo", t, press);
            // Its word stands at the row's edge.
            Tip::new("git-undo-commit-tip", tip, button).flex_none().mr(px(-6.0))
        });
        let subject = cut_text(("git-to-push", at), visible_name(&commit.subject));
        let line = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .child(mark)
            .child(subject.flex_1().min_w(px(0.0)))
            .child(when)
            .children(undo);
        div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(line)
    }
}

/// The room of a commit's ring: as wide as a tick.
const MARK: f32 = 16.0;

/// A row that is pressed.
fn row(id: &'static str, t: &ChromeTheme) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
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
