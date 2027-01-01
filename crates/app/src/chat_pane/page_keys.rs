//! The way to a page of the chat: by the keys, from one to the next with what is pinned, in the
//! order they stand in, and to the one a search found words in. The page gone to has a ring, and as
//! long as that shows the message field's Enter opens it, the menu key has its menu and Esc lets go
//! of it.

use gpui::{Bounds, Context, ListOffset, Pixels, Window, point, px, size};
use trunkr_chat::model::Kind;
use trunkr_chat::page;
use trunkr_chat::pages::written_in;
use trunkr_chat::rows::Row;
use trunkr_chat::text::{Block, Source};
use trunkr_ui::{Align, MenuFamily, open_dropdown_off};

use super::menus::About;
use super::stills::{FOOT, Key};
use super::{ChatEvent, ChatView};
use crate::pane::{ChatAsks, PageWay};
use crate::workspace::OpenPaneMenu;

/// How much stands over a page that was gone to.
const OVER: f32 = 24.0;
/// So many frames may go by until the row of a page that was gone to is drawn.
const FRAMES: u8 = 8;

/// What the keys go to: a row, and which of its blocks where it is a page and not the row's pin.
type Mark = (usize, Option<usize>);

impl ChatView {
    /// The page with the ring and where it lies, while any of it shows.
    fn page_at(&self) -> Option<(Bounds<Pixels>, Key)> {
        let at = self.stills.at.as_ref()?;
        let view = self.list.viewport_bounds();
        let seen = |(lies, key): &&(Bounds<Pixels>, Key)| key == at && lies.intersects(&view);
        self.stills.places.iter().find(seen).cloned()
    }

    /// The keys let go of the page they are at. Whether there was one.
    pub(super) fn leave_page(&mut self, cx: &mut Context<Self>) -> bool {
        self.stills.goes = None;
        let was = self.stills.at.take().is_some();
        if was {
            cx.notify();
        }
        was
    }

    fn row_with(&self, entry: u64) -> Option<usize> {
        let is = |row: &Row| matches!(row, Row::User(id) | Row::Text(id) if *id == entry);
        self.shown.iter().position(|(row, _)| is(row))
    }

    /// The pin and the pages of a row, in the order they stand in.
    fn marks_in(&self, row: usize) -> Vec<Mark> {
        let Some((Row::User(id) | Row::Text(id), _)) = self.shown.get(row) else {
            return Vec::new();
        };
        let pinned = self.place.is_none() && self.pins.has(self.chat(), *id);
        let mut all: Vec<Mark> = pinned.then_some((row, None)).into_iter().collect();
        let thread = self.chat().thread_of(self.place.as_deref());
        if let Some(Kind::Text { text, .. }) = thread.and_then(|t| t.entry(*id)).map(|e| &e.kind)
            && page::may_have(text)
            && !self.stills.off
        {
            let blocks = self.page(*id, text);
            let is = |block: &Block| matches!(block, Block::Page { open: false, .. });
            all.extend(
                blocks.iter().enumerate().filter(|(_, b)| is(b)).map(|(n, _)| (row, Some(n))),
            );
        }
        all
    }

    /// To the pin or the page before, or after: from the page with the ring, else from what shows.
    pub(super) fn jump_mark(&mut self, back: bool, cx: &mut Context<Self>) {
        let (top, view) = (self.list.logical_scroll_top().item_ix, self.list.viewport_bounds());
        let at = self
            .stills
            .at
            .clone()
            .filter(|_| self.stills.goes.is_some() || self.page_at().is_some());
        let from: Option<Mark> = match (at, self.stills.pin) {
            (Some(key), _) => self.row_with(key.entry).map(|row| (row, Some(key.n))),
            (None, Some(pin)) => {
                self.row_with(pin).filter(|row| *row == top).map(|row| (row, None))
            }
            (None, None) => None,
        };
        let lies = |(row, n): &Mark| {
            let (n, Some((Row::Text(id), _))) = ((*n)?, self.shown.get(*row)) else { return None };
            let is = |key: &Key| key.entry == *id && key.n == n;
            self.stills.places.iter().find(|(_, key)| is(key)).map(|(at, _)| *at)
        };
        let fits = |mark: &Mark| match (from, back) {
            (Some(from), true) => *mark < from,
            (Some(from), false) => *mark > from,
            // A page that shows has no ring yet, so that is where to go.
            (None, true) => lies(mark).map_or(mark.0 < top, |at| at.top() < view.bottom()),
            (None, false) => lies(mark).map_or(mark.0 > top, |at| at.top() >= view.top()),
        };
        let to = match back {
            true => (0..self.shown.len())
                .rev()
                .find_map(|row| self.marks_in(row).into_iter().rfind(fits)),
            false => {
                (0..self.shown.len()).find_map(|row| self.marks_in(row).into_iter().find(fits))
            }
        };
        let Some((row, n)) = to else { return };
        let Some((Row::User(entry) | Row::Text(entry), _)) = self.shown.get(row) else { return };
        let entry = *entry;
        match n {
            Some(n) => {
                self.go_to_page(Key { place: self.place.clone(), entry, n }, cx);
            }
            None => {
                self.scrolled_by_hand();
                self.leave_page(cx);
                self.stills.pin = Some(entry);
                self.list.pause_following_tail();
                self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.0) });
                cx.notify();
            }
        }
    }

    /// Whether all of the page of `key` shows.
    fn page_shows(&self, key: &Key) -> bool {
        let view = self.list.viewport_bounds();
        let lies = self.stills.places.iter().find(|(_, its)| its == key);
        lies.is_some_and(|(at, _)| at.top() >= view.top() && at.bottom() <= view.bottom())
    }

    /// How far down its row the page of `key` is, as [`Self::travel`] goes by it: its top is to stand
    /// just under the chat's. As it is drawn, or else about right.
    fn page_down(&self, key: &Key) -> Option<(f32, bool)> {
        let view = self.list.viewport_bounds();
        let row = self.row_with(key.entry).and_then(|row| self.list.bounds_for_item(row));
        let lies = self.stills.places.iter().find(|(_, its)| its == key);
        if let Some((row, (at, _))) = row.zip(lies) {
            let over = ((view.size.height - at.size.height) / 2.0).clamp(px(0.0), px(OVER));
            let down = at.top() - row.top() - over;
            return Some((self.down_for(f32::from(down), f32::from(row.size.height)), true));
        }
        let thread = self.chat().thread_of(self.place.as_deref())?;
        let Kind::Text { text, .. } = &thread.entry(key.entry)?.kind else { return None };
        let blocks = self.page(key.entry, text);
        let html = |b: &Block| matches!(b, Block::Page { what: Source::Html(_), .. });
        let nth = blocks.get(key.n).filter(|b| html(b));
        let nth = nth.map(|_| blocks[..key.n].iter().filter(|b| html(b)).count());
        let part = match nth {
            Some(nth) => self.page_part(key.entry, text, nth),
            None => key.n as f32 / blocks.len().max(1) as f32,
        };
        Some((part, false))
    }

    /// Goes to the page of `key` and puts the ring around it. How much too low that will stand, as
    /// the conversation ends before.
    pub(super) fn go_to_page(&mut self, key: Key, cx: &mut Context<Self>) -> f32 {
        self.stills.at = Some(key.clone());
        self.stills.pin = None;
        cx.notify();
        if self.page_shows(&key) {
            self.stills.goes = None;
            return 0.0;
        }
        let down = self.page_down(&key).map_or(0.0, |(down, _)| down);
        let short = self.travel((key.entry, down), cx);
        self.stills.goes = Some((key, FRAMES));
        short
    }

    /// The page that was gone to is drawn now: from here on it is known where that is, and as it
    /// may have been about right only, the last bit of the way comes after.
    pub(super) fn follow_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, left)) = self.stills.goes.take() else { return };
        window.request_animation_frame();
        if self.moves() {
            self.stills.goes = Some((key, left));
            return;
        }
        match self.page_down(&key) {
            _ if self.page_shows(&key) => {}
            Some((down, true)) => {
                self.travel((key.entry, down), cx);
            }
            _ if left > 0 => self.stills.goes = Some((key, left - 1)),
            _ => {}
        }
        // The marks beside the bar go by what shows again.
        if self.stills.goes.is_none() {
            self.rail_reads_on();
        }
    }

    /// An older version opens where it stands.
    fn unfold_page(&mut self, key: &Key) {
        if self.stills.version(key).is_some_and(|version| version.newest.is_some()) {
            self.stills.opened.insert(key.clone());
        }
    }

    /// The page of `entry` in which `find` (lower case) stands, or in whose title: none where the
    /// answer says it in its own words first.
    pub(super) fn page_with(&self, entry: u64, find: &str) -> Option<Key> {
        let kind = &self.chat().thread.entry(entry)?.kind;
        let Kind::Text { text, .. } = kind else { return None };
        if page::count(text) == 0 {
            return None;
        }
        let (words, lines) = page::without_at(text);
        let low = words.to_lowercase();
        let nth = match low.find(find) {
            Some(at) => {
                let ends =
                    |from: usize| low.get(from..).and_then(|l| l.find('\n')).map(|n| from + n);
                let on = |from: &usize| *from <= at && ends(*from).is_none_or(|end| at < end);
                lines.iter().position(on)?
            }
            None => {
                let mut all = written_in(text, None).into_iter();
                let has = |html: &str| page::words(html).to_lowercase().contains(find);
                let n = all.find(|page| has(&page.html))?.block;
                return Some(Key { place: None, entry, n });
            }
        };
        let blocks = self.page(entry, text);
        let html = |b: &Block| matches!(b, Block::Page { what: Source::Html(_), .. });
        let n = blocks.iter().enumerate().filter(|(_, b)| html(b)).nth(nth)?.0;
        Some(Key { place: None, entry, n })
    }

    /// The page of `entry` whose file is called `file`.
    pub(super) fn page_in(&self, entry: u64, file: &str) -> Option<Key> {
        let kind = &self.chat().thread.entry(entry)?.kind;
        let Kind::Text { text, .. } = kind else { return None };
        let n = written_in(text, None).into_iter().find(|page| page.file() == file)?.block;
        Some(Key { place: None, entry, n })
    }

    /// Goes to a page that was looked for, in the conversation itself, and opens it where it is an
    /// older version.
    pub(super) fn find_page(&mut self, key: Key, cx: &mut Context<Self>) -> f32 {
        self.unfold_page(&key);
        self.go_to_page(key, cx)
    }

    // ---- the keys at it ------------------------------------------------------------------------

    /// Enter in the message field, while a page has the ring: it opens. Whether there is one.
    pub(super) fn enter_opens(&mut self, cx: &mut Context<Self>) -> bool {
        if self.popup.is_some() || self.rail.reel.open {
            return false;
        }
        let Some((_, key)) = self.page_at() else { return false };
        if self.stills.is_folded(&key) {
            self.fold_page(&key, cx);
        } else if let Some(file) = self.stills.file(&key) {
            let beside = trunkr_core::flags::Flags::this_build().browser_pane;
            let way = if beside { PageWay::Beside } else { PageWay::Browser };
            cx.emit(ChatEvent::Asks(ChatAsks::Page(file, way)));
        }
        true
    }

    /// The menu key, while a page has the ring: its menu, at its foot. Else it is the pane's.
    pub(super) fn page_menu_key(
        &mut self,
        _: &OpenPaneMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((lies, key)) = self.page_at().filter(|_| !self.covered(cx)) else { return };
        cx.stop_propagation();
        let rows = self.page_menu(&key, cx);
        if rows.is_empty() {
            return;
        }
        self.about = Some(About::Page(key));
        let high = px(FOOT).min(lies.size.height);
        let foot = point(lies.left(), lies.bottom() - high);
        let foot = Bounds::new(foot, size(lies.size.width, high));
        open_dropdown_off(window, cx, MenuFamily::Floating, (foot, Align::Right), rows);
        cx.notify();
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{Entity, Focusable, Modifiers, TestAppContext, VisualTestContext};
    use trunkr_core::flags::Flags;

    use super::super::stills::tests::{chat, settle, temp, turns};
    use super::*;

    fn page(title: &str, words: &str) -> String {
        format!("Look:\n\n```html page {title}\n<p>{words}</p>\n```\n")
    }

    /// Titles of pages and what is `said` between them, each an answer of its own.
    fn says(view: &Entity<ChatView>, said: &[&str], cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.talk = trunkr_chat::talk::Talk::new(turns(said));
                view.changed(cx);
                window.focus(&view.composer.focus_handle(cx), cx);
            })
        });
        settle(cx);
    }

    /// The block and the entry the ring is at, and whether all of that page shows.
    fn at(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<(u64, bool)> {
        settle(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            let key = view.stills.at.as_ref()?;
            Some((key.entry, view.page_shows(key)))
        })
    }

    /// WHEN Ctrl+Shift+Up and Down are pressed THEN the ring goes from page to page and each shows,
    /// Enter opens it, and Esc or a letter lets go of it.
    #[gpui::test]
    fn the_keys_go_from_page_to_page(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, asked, cx) = chat("Hello", false, 300.0, data.as_path(), cx);
        let long = "A line.\n\n".repeat(60);
        let [one, two, three] = ["One", "Two", "Three"].map(|title| page(title, title));
        says(&view, &[&one, &long, &two, &three], cx);
        let ids: Vec<u64> = cx.update(|_, cx| {
            let entries = view.read(cx).chat().thread.entries();
            entries.iter().map(|entry| entry.id).collect()
        });
        let goes = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            at(&view, cx)
        };
        assert_eq!(goes("ctrl-shift-up", cx), Some((ids[3], true)));
        assert_eq!(goes("ctrl-shift-up", cx), Some((ids[2], true)));
        assert_eq!(goes("ctrl-shift-up", cx), Some((ids[0], true)));
        assert_eq!(goes("ctrl-shift-up", cx), Some((ids[0], true)), "there is none before it");
        assert_eq!(goes("ctrl-shift-down", cx), Some((ids[2], true)));
        assert_eq!(goes("enter", cx), Some((ids[2], true)));
        let (file, way) = asked.borrow_mut().pop().expect("Enter opened nothing");
        assert!(file.to_string_lossy().contains("two-"));
        let beside = Flags::this_build().browser_pane;
        assert_eq!(way, if beside { PageWay::Beside } else { PageWay::Browser });
        assert_eq!(goes("escape", cx), None);
        assert_eq!(goes("ctrl-shift-up", cx), Some((ids[3], true)), "it goes on from what shows");
        cx.simulate_input("a");
        assert_eq!(at(&view, cx), None);
        cx.simulate_keystrokes("enter");
        assert!(asked.borrow().is_empty(), "Enter sends again");

        // A click on a page's button leaves the keys at the message field.
        if beside {
            goes("ctrl-shift-up", cx);
            let button = cx.debug_bounds("button:page-beside-1").expect("no way to it");
            cx.simulate_click(button.center(), Modifiers::none());
            assert_eq!(asked.borrow_mut().drain(..).count(), 1);
            let field = |window: &mut Window, cx: &mut gpui::App| {
                view.read(cx).composer.focus_handle(cx).is_focused(window)
            };
            assert!(cx.update(field));
        }
    }

    /// WHEN words are looked for that stand in a page only THEN the search finds them and goes to
    /// that page, which opens where it is an older version.
    #[gpui::test]
    fn a_search_goes_to_the_page_with_the_words(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat("Hello", false, 200.0, data.as_path(), cx);
        let long = "A line.\n\n".repeat(60);
        let old = page("Plan", "Tidy the attic");
        let new = page("Plan", "Paint the fence");
        says(&view, &[&old, &long, &new, &long], cx);
        let ids: Vec<u64> = cx.update(|_, cx| {
            let entries = view.read(cx).chat().thread.entries();
            entries.iter().map(|entry| entry.id).collect()
        });
        for (find, entry) in [("the fence", ids[2]), ("THE ATTIC", ids[0])] {
            let find = find.to_lowercase();
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    let key = view.page_with(entry, &find).expect("it is not found");
                    view.find_page(key, cx);
                })
            });
            assert_eq!(at(&view, cx), Some((entry, true)), "{find}");
        }
        cx.update(|_, cx| {
            let view = view.read(cx);
            let key = view.stills.at.clone().unwrap();
            assert!(!view.stills.is_folded(&key));
            assert!(view.page_with(ids[0], "look").is_none(), "the answer says that itself");
            assert_eq!(view.page_with(ids[0], "plan").map(|key| key.n), Some(1), "its title");
        });
    }
}
