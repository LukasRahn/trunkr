//! What the row of a checkout says at its end of the work in it: `+120 -14` of what is not committed,
//! how far the branch is from the one it follows, a mark for its pull request, and one where another
//! checkout changes the same lines. All of it as faint as the rest of the row's end; its tooltip says it
//! in words.

use gpui::{Transformation, radians, svg};
use trunkr_core::sftp::visible_name;
use trunkr_git::pulls::{Mark, RowPull};
use trunkr_git::remote::Apart;
use trunkr_git::work::Uncommitted;

use super::*;
use crate::workspace::projects::Work;

/// The mark of a pull request, and the place it can be pressed in.
const GLYPH: f32 = 14.0;
pub(super) const MARK_W: f32 = 22.0;

/// `+120 -14`, or what there is to say where no line could be counted.
fn files_text(files: &Uncommitted) -> Option<String> {
    let count = |sign: char, n: u32| match n {
        0 => None,
        n if n < 10_000 => Some(format!("{sign}{n}")),
        n => Some(format!("{sign}{}k", n / 1000)),
    };
    if files.conflicts > 0 {
        return Some(counted(files.conflicts, "conflict"));
    }
    let lines: Vec<String> =
        [count('+', files.added), count('\u{2212}', files.deleted)].into_iter().flatten().collect();
    match files.files {
        0 => None,
        n if lines.is_empty() => Some(counted(n, "file")),
        _ => Some(lines.join(" ")),
    }
}

fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn apart_text(apart: Apart) -> Option<String> {
    let part = |arrow: char, n: u32| (n > 0).then(|| format!("{arrow}{n}"));
    let parts = [part('\u{2191}', apart.ahead), part('\u{2193}', apart.behind)];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// What the end of a row says of the work there, what counts most first.
pub(super) fn texts(work: &Work) -> Vec<SharedString> {
    let all = [files_text(&work.files), apart_text(work.apart)];
    all.into_iter().flatten().map(SharedString::from).collect()
}

/// The same in words, a line each, for the tooltip.
pub(super) fn words(work: &Work) -> Vec<String> {
    let Uncommitted { files, conflicts, .. } = work.files;
    let not_committed = (files > 0).then(|| {
        let what = counted(files, "uncommitted file");
        let lines = Uncommitted { conflicts: 0, ..work.files };
        match files_text(&lines).filter(|_| lines.added + lines.deleted > 0) {
            Some(lines) => format!("{what}, {lines}"),
            None => what,
        }
    });
    let conflicts = (conflicts > 0).then(|| counted(conflicts, "conflict"));
    let to = |n: u32, what: &str| format!("{} {what}", counted(n as usize, "commit"));
    let apart = match (work.apart.ahead, work.apart.behind) {
        (0, 0) => None,
        (ahead, 0) => Some(to(ahead, "to push")),
        (0, behind) => Some(to(behind, "to pull")),
        (ahead, behind) => Some(format!("{}, {behind} to pull", to(ahead, "to push"))),
    };
    let pull = work.pull.map(|pull| format!("Pull request {}", pull.line()));
    [not_committed, conflicts, apart, pull].into_iter().flatten().collect()
}

/// How a pull request is drawn at a row's end. `None`: it was closed, which only the tooltip says.
fn glyph(pull: &RowPull, t: &ChromeTheme) -> Option<AnyElement> {
    let still = |data, colour| Some(icon(data, GLYPH).text_color(hsla(colour)).into_any_element());
    match pull.mark() {
        Mark::Open | Mark::Draft => still(icons::GIT_PULL, t.text_faint),
        Mark::Failed => still(icons::CLOSE, t.danger),
        Mark::Passed => still(icons::CHECK, t.added),
        Mark::Merged => still(icons::GIT_MERGED, t.text_dim),
        Mark::Runs => {
            let turned = radians(Workspace::ring_at() * std::f32::consts::TAU);
            let ring = svg().data(icons::RING).flex_none().size(px(GLYPH - 3.0));
            let ring = ring.text_color(hsla(t.text_dim));
            Some(ring.with_transformation(Transformation::rotate(turned)).into_any_element())
        }
        Mark::Closed => None,
    }
}

impl Workspace {
    /// The mark of a checkout that changes the same lines as another: a press shows both. It is as
    /// faint as the rest once somebody looked.
    pub(super) fn clash_mark(
        &self,
        spot: (usize, usize),
        key: &str,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        let words = self.clash_words(spot);
        if words.is_empty() {
            return None;
        }
        let t = &rail.t;
        let colour = if self.clash_was_seen(spot) { t.text_faint } else { t.warning };
        let glyph = icon(icons::CLASH, GLYPH).text_color(hsla(colour));
        let show = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.show_clash(spot, window, cx)
        };
        let says = words.into_iter().map(Said::always).collect();
        let id = SharedString::from(format!("row-clash-{key}"));
        Some(self.row_mark(id, glyph.into_any_element(), says, show, rail, cx))
    }

    /// The mark of the pull request of the checkout at `spot`: a press shows it in the tab Git.
    pub(super) fn pull_mark(
        &self,
        spot: (usize, usize),
        key: &str,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        let pull = self.work_at(spot).pull?;
        let glyph = glyph(pull, &rail.t)?;
        let title = visible_name(&pull.title);
        let says = [title, format!("Pull request {}", pull.line())];
        let says = says.into_iter().filter(|line| !line.is_empty()).map(Said::always).collect();
        let show = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.show_pull(spot, window, cx)
        };
        let id = SharedString::from(format!("row-pull-{key}"));
        Some(self.row_mark(id, glyph, says, show, rail, cx))
    }

    /// A mark at a row's end that can be pressed.
    fn row_mark(
        &self,
        id: SharedString,
        glyph: AnyElement,
        says: Vec<Said>,
        show: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Tip {
        let selector = id.clone();
        let mark = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(MARK_W))
            .h(px(BUTTON))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(rail.t.button())))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                show(this, window, cx);
            }))
            .child(glyph);
        rail.tip(SharedString::from(format!("{id}-tip")), says, mark).flex_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_row_says_only_what_there_is() {
        let work = |files, conflicts, added, deleted, ahead, behind| Work {
            files: Uncommitted { files, conflicts, added, deleted },
            apart: Apart { ahead, behind },
            pull: None,
        };
        let says = |work: Work| (texts(&work).join("  "), words(&work).join(" / "));
        let both = |short: &str, long: &str| (short.to_owned(), long.to_owned());
        assert_eq!(says(work(0, 0, 0, 0, 0, 0)), both("", ""));
        assert_eq!(
            says(work(5, 0, 120, 14, 2, 1)),
            both(
                "+120 \u{2212}14  \u{2191}2 \u{2193}1",
                "5 uncommitted files, +120 \u{2212}14 / 2 commits to push, 1 to pull"
            )
        );
        assert_eq!(says(work(1, 0, 0, 0, 0, 0)), both("1 file", "1 uncommitted file"));
        assert_eq!(says(work(9, 0, 41_300, 0, 0, 1)).0, "+41k  \u{2193}1");
        assert_eq!(
            says(work(3, 1, 7, 0, 0, 0)),
            both("1 conflict", "3 uncommitted files, +7 / 1 conflict")
        );
    }
}
