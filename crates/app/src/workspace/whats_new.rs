//! "What's new": a page for each big thing, with a large picture over its name and one line, and
//! after them a list of the rest. A note is a big thing where [`PICTURES`] has its picture. It comes up
//! by itself once after an update ([`super::onboarding`]); Help opens it again.
//!
//! Next, Back, the dots and the arrow keys turn the pages; Esc and the ✕ close it, and a press beside
//! it where the user opened it.

use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, ObjectFit,
    RenderImage, ScrollHandle, Window, div, img, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::onboarding::{News, Release, ReleaseNote, news};
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, IconButton, IconKind, RowKey, ScrollArea, Tip,
    chrome, hsla, inner_rpx, open_bare_card, read_on, rpx,
};

/// The pictures, by the title of their note: 1400 × 838, twice the size they are shown at.
const PICTURES: &[(&str, &[u8])] = &[
    (
        "Every agent and every terminal at a glance",
        include_bytes!("../../resources/news/overview.webp"),
    ),
    ("Home says who needs you", include_bytes!("../../resources/news/home.webp")),
    (
        "Pages your agents make stay beside the chat",
        include_bytes!("../../resources/news/pages.webp"),
    ),
    (
        "Everything a branch changed, in one scroll",
        include_bytes!("../../resources/news/branch.webp"),
    ),
    (
        "Twelve new themes, each for day and night",
        include_bytes!("../../resources/news/themes.webp"),
    ),
];

/// The card; what a low window has less of is the picture.
const WIDTH: f32 = 700.0;
const HIGH: f32 = 560.0;
/// What a dialog leaves of the window's height, and its two lines.
const LEFT_FREE: f32 = 82.0;
/// The words under the picture, two lines of them, and the row at the foot.
const WORDS: f32 = 88.0;
const FOOT: f32 = 54.0;
const SIDE: f32 = 26.0;
/// A page comes in from the side it lies on.
const TURN_MS: u64 = 320;
const TURN_FROM: f32 = 22.0;
/// A dot, the one of the page that shows, and the room a press has.
const DOT: f32 = 7.0;
const DOT_HERE: f32 = 18.0;
const DOT_ROOM: f32 = 20.0;
/// How far an arrow key moves the list.
const ROW: f32 = 48.0;

fn picture_of(note: &ReleaseNote) -> Option<&'static [u8]> {
    PICTURES.iter().find(|(title, _)| *title == note.title).map(|(_, picture)| *picture)
}

/// Whether there is a big thing among `releases`.
pub(super) fn is_big(releases: &[&'static Release]) -> bool {
    releases.iter().flat_map(|release| release.notes).any(|note| picture_of(note).is_some())
}

/// Opens it for `releases`, the newest first; `number` is the running version's. Nothing to show puts
/// up nothing, never an empty card. `unbidden`: it comes up by itself, once, so a press beside it does
/// not close it: that may be the one which brings the window forward.
pub(super) fn open(
    releases: &[&'static Release],
    number: Option<&'static str>,
    unbidden: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let news = news(releases, |note| picture_of(note).is_some());
    if news.pages.is_empty() && news.rest.is_empty() {
        return;
    }
    let title = match number {
        Some(number) => format!("What's new in Trunkr {number}"),
        None => "What's new in Trunkr".into(),
    };
    let view = cx.new(|cx| WhatsNew::new(news, number, cx));
    let opts = CardOptions {
        title: title.into(),
        content: view.clone().into(),
        focus: view.read(cx).main.clone(),
        width: WIDTH,
        form: unbidden,
        can_dismiss: None,
        close_button: false,
    };
    let card = open_bare_card(window, cx, opts, |_, _| {});
    view.update(cx, |view, _| view.card = card);
}

struct WhatsNew {
    news: News<'static>,
    number: Option<&'static str>,
    /// The pages' pictures, once they are read.
    pictures: Vec<Option<Arc<RenderImage>>>,
    at: usize,
    /// The page before this one, which this one comes in over, and how many times it was turned.
    before: Option<usize>,
    turns: usize,
    /// The main button: Enter goes on.
    main: FocusHandle,
    list: ScrollHandle,
    card: Option<CardHandle>,
}

impl WhatsNew {
    fn new(news: News<'static>, number: Option<&'static str>, cx: &mut Context<Self>) -> Self {
        let pictures = vec![None; news.pages.len()];
        for (at, note) in news.pages.iter().enumerate() {
            let Some(bytes) = picture_of(note) else { continue };
            let read = cx.background_spawn(async move { drawn(bytes) });
            cx.spawn(async move |this, cx| {
                let picture = read.await;
                let _ = this.update(cx, |this, cx| {
                    this.pictures[at] = picture;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.on_release(|this, cx| {
            let gone = std::mem::take(&mut this.pictures);
            cx.defer(move |cx| {
                gone.into_iter().flatten().for_each(|picture| cx.drop_image(picture, None))
            });
        })
        .detach();
        let main = cx.focus_handle().tab_stop(true);
        let (at, turns, list) = (0, 0, ScrollHandle::new());
        WhatsNew { news, number, pictures, at, before: None, turns, main, list, card: None }
    }

    /// How many pages there are, the list at their end with them.
    fn count(&self) -> usize {
        self.news.pages.len() + usize::from(!self.news.rest.is_empty())
    }

    fn turn_to(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at == self.at || at >= self.count() {
            return;
        }
        self.before = Some(self.at);
        self.at = at;
        self.turns += 1;
        if at == 0 {
            // Back is not there on the first page, and the keys would go with it.
            window.focus(&self.main, cx);
        }
        cx.notify();
    }

    /// Closes it, after this view's own update: closing looks at where the keys are in it.
    fn close(&self, window: &mut Window, cx: &mut App) {
        if let Some(card) = self.card.clone() {
            window.defer(cx, move |window, cx| card.close(window, cx));
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = RowKey::of(&e.keystroke) else { return };
        let is_list = self.at == self.news.pages.len();
        match key {
            RowKey::In => self.turn_to(self.at + 1, window, cx),
            RowKey::Out if self.at > 0 => self.turn_to(self.at - 1, window, cx),
            RowKey::Out => {}
            RowKey::Up | RowKey::Down if is_list => {
                let (mut offset, most) = (self.list.offset(), self.list.max_offset().y);
                let by = px(if key == RowKey::Up { ROW } else { -ROW });
                offset.y = (offset.y + by).clamp(-most, px(0.0));
                self.list.set_offset(offset);
                cx.notify();
            }
            _ if is_list && read_on(&self.list, key) => cx.notify(),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Page `at` of the big things: its picture as large as there is room for.
    fn picture(&self, at: usize, t: &ChromeTheme) -> AnyElement {
        let round = inner_rpx(tokens::RADIUS_LG);
        let area = div().absolute().top_0().left_0().size_full().bg(hsla(t.bg));
        let area = area.rounded_tl(round).rounded_tr(round);
        let picture = self.pictures.get(at).cloned().flatten();
        area.children(picture.map(|picture| {
            let picture = img(picture).size_full().object_fit(ObjectFit::Cover);
            picture.rounded_tl(round).rounded_tr(round)
        }))
        .into_any_element()
    }

    fn page(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(note) = self.news.pages.get(self.at) else { return self.rest(t, cx) };
        let from = self.before.filter(|&before| before < self.news.pages.len());
        let side = if self.before.is_some_and(|before| before > self.at) { -1.0 } else { 1.0 };
        let comes = div().absolute().top_0().left_0().size_full().child(self.picture(self.at, t));
        let comes = match self.before {
            Some(_) => {
                let turn = motion::animation(cx, TURN_MS, Curve::EASE_OUT);
                let come = move |el: gpui::Div, d: f32| {
                    el.opacity(d).left(px(side * TURN_FROM * (1.0 - d)))
                };
                comes.with_animation(("news-turn", self.turns), turn, come).into_any_element()
            }
            None => comes.into_any_element(),
        };
        let picture = div()
            .debug_selector(|| "news-picture".into())
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .children(from.map(|before| self.picture(before, t)))
            .child(comes);
        let words = div()
            .flex_none()
            .h(px(WORDS))
            .px(px(SIDE))
            .pt(px(18.0))
            .child(heading(note.title))
            .children(note.body.map(|body| {
                let body = div().mt(px(3.0)).text_size(px(tokens::UI_FONT_MD)).child(body);
                body.text_color(hsla(t.text_dim)).line_clamp(2)
            }));
        let page = div().flex_1().min_h(px(0.0)).flex().flex_col();
        page.child(picture).child(words).into_any_element()
    }

    /// What has no page of its own.
    fn rest(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let many = self.news.rest.len() > 1;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, (version, notes)) in self.news.rest.iter().enumerate() {
            if many {
                let head = div().mt(px(if i == 0 { 0.0 } else { tokens::SPACE_LG }));
                let head = head.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
                rows.push(head.child(*version).into_any_element());
            }
            for (at, note) in notes.iter().enumerate() {
                let row =
                    div().py(px(9.0)).when(at > 0, |d| d.border_t_1().border_color(hsla(t.border)));
                let row = row
                    .child(div().text_size(px(tokens::UI_FONT_MD)).child(note.title))
                    .children(note.body.map(|body| {
                        let body = div().text_size(px(tokens::UI_FONT_SM)).child(body);
                        body.text_color(hsla(t.text_dim))
                    }));
                rows.push(row.into_any_element());
            }
        }
        let title = if self.news.pages.is_empty() { "What's new" } else { "Also new" };
        let list = ScrollArea::new("news-list", &self.list).padding(SIDE - 12.0, tokens::SPACE_MD);
        let list = div().flex_1().min_h(px(0.0)).child(list.chrome(*t).children(rows));
        let page = div()
            .debug_selector(|| "news-rest".into())
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .pl(px(SIDE))
            .pt(px(SIDE))
            .child(heading(title))
            .child(list);
        match self.before {
            Some(_) => {
                let turn = motion::animation(cx, TURN_MS, Curve::EASE_OUT);
                let come = |el: gpui::Div, d: f32| el.opacity(d);
                page.with_animation(("news-turn", self.turns), turn, come).into_any_element()
            }
            None => page.into_any_element(),
        }
    }

    /// The pages as dots, the one that shows a longer one.
    fn dots(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let titles = self.news.pages.iter().map(|note| note.title);
        let titles = titles.chain((!self.news.rest.is_empty()).then_some("Also new"));
        let dot = |(at, title): (usize, &'static str)| {
            let here = at == self.at;
            let (wide, fill) = if here { (DOT_HERE, t.accent) } else { (DOT, t.text_faint) };
            let dot = div()
                .id(("news-dot", at))
                .debug_selector(move || format!("news-dot-{at}"))
                .flex()
                .items_center()
                .justify_center()
                .w(px(DOT_ROOM.max(wide + 6.0)))
                .h(px(DOT_ROOM))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| this.turn_to(at, window, cx)))
                .child(div().w(px(wide)).h(px(DOT)).rounded(rpx(DOT / 2.0)).bg(hsla(fill)));
            Tip::new(("news-dot-tip", at), title, dot).above().into_any_element()
        };
        titles.enumerate().map(dot).collect()
    }

    fn foot(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let (at, count) = (self.at, self.count());
        let back = (at > 0).then(|| {
            Button::new("news-back", "Back")
                .on_press(cx.listener(move |this, _, window, cx| this.turn_to(at - 1, window, cx)))
        });
        let last = at + 1 == count;
        let main = Button::new("news-next", if last { "Got it" } else { "Next" })
            .variant(ButtonVariant::Primary)
            .focus_handle(&self.main)
            .on_press(cx.listener(move |this, _, window, cx| match last {
                false => this.turn_to(at + 1, window, cx),
                true => this.close(window, cx),
            }));
        let dots = (count > 1).then(|| div().flex().flex_none().children(self.dots(t, cx)));
        let number = self.number.map(|number| {
            let number = div().min_w(px(0.0)).truncate().child(format!("Trunkr {number}"));
            number.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(FOOT))
            // The first dot stands under the words, its room beside them.
            .pl(px(SIDE - (DOT_ROOM - DOT) / 2.0))
            .pr(px(tokens::SPACE_LG + 4.0))
            .pb(px(tokens::SPACE_SM))
            .children(dots)
            .children(number)
            .child(div().flex_1())
            .children(back)
            .child(main)
            .into_any_element()
    }
}

fn heading(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(tokens::UI_FONT_LG * 1.3))
        .font_weight(FontWeight::SEMIBOLD)
        .truncate()
        .child(text)
}

impl Render for WhatsNew {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let room = f32::from(window.viewport_size().height) - LEFT_FREE;
        // Over the picture, on a ground of its own.
        let cross = div()
            .absolute()
            .top(px(tokens::SPACE_MD))
            .right(px(tokens::SPACE_MD))
            .rounded(rpx(tokens::RADIUS_XS))
            .bg(hsla(Rgba { a: 0.86, ..t.bg_elev }))
            .child(
                IconButton::close("news-close", IconKind::Close)
                    .chrome(t)
                    .on_press(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );
        div()
            .debug_selector(|| "whats-new".into())
            .h(px(HIGH.min(room).max(WORDS + FOOT)))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key))
            // The keys stay where they are: a press with any button would give them to the card.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .child(self.page(&t, cx))
            .child(self.foot(&t, cx))
            .child(cross)
    }
}

/// A picture as gpui draws it.
fn drawn(webp: &[u8]) -> Option<Arc<RenderImage>> {
    let picture = image::load_from_memory_with_format(webp, image::ImageFormat::WebP).ok()?;
    let mut picture = picture.into_rgba8();
    picture.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

#[cfg(test)]
mod tests {
    use super::super::Workspace;
    use super::super::onboarding::bare_window;
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use trunkr_core::onboarding::{CHANGELOG, MOST_PAGES, NoteKind};

    const fn note(title: &'static str) -> ReleaseNote {
        ReleaseNote { kind: NoteKind::Feature, title, body: Some("One line about it.") }
    }

    const BIG: &[ReleaseNote] = &[
        note("Home says who needs you"),
        note("A small thing"),
        note("Everything a branch changed, in one scroll"),
    ];
    const LOG: &[Release] = &[Release { version: "0.9.0", notes: BIG }];
    const ONE: &[Release] = &[Release { version: "0.9.0", notes: &[BIG[0]] }];

    fn opened<'a>(
        log: &'static [Release],
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (ws, cx) = bare_window(cx);
        cx.update(|window, cx| {
            let off = motion::Motion { mode: motion::Mode::Off, ..Default::default() };
            motion::set(cx, off);
            window.activate_window();
            open(&log.iter().collect::<Vec<_>>(), Some("0.9.0"), false, window, cx)
        });
        settle(cx);
        (ws, cx)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn"));
        cx.simulate_click(at.center(), Modifiers::none());
        settle(cx);
    }

    fn up(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| ws.read(cx).overlay.read(cx).dialog_count())
    }

    /// WHEN the notes have big things THEN each has a page with its picture, the last page lists the
    /// rest, and its button closes it; Next, Back and the dots turn the pages.
    #[gpui::test]
    fn each_big_thing_has_a_page_and_the_last_lists_the_rest(cx: &mut TestAppContext) {
        let (ws, cx) = opened(LOG, cx);
        assert!(cx.debug_bounds("news-picture").is_some() && up(&ws, cx) == 1);
        assert!(cx.debug_bounds("button:news-back").is_none(), "back from the first page");
        click("button:news-next", cx);
        assert!(cx.debug_bounds("news-picture").is_some());
        click("button:news-next", cx);
        assert!(cx.debug_bounds("news-rest").is_some(), "no list at the end");
        assert!(cx.debug_bounds("news-picture").is_none());
        click("button:news-back", cx);
        assert!(cx.debug_bounds("news-picture").is_some());
        click("news-dot-2", cx);
        assert!(cx.debug_bounds("news-rest").is_some(), "a dot leads nowhere");
        click("button:news-next", cx);
        assert_eq!(up(&ws, cx), 0, "Got it leaves it up");
    }

    /// WHEN the keyboard is used THEN Enter goes on, the arrows turn the pages both ways and never
    /// past their ends, and Esc closes it.
    #[gpui::test]
    fn the_keyboard_turns_the_pages(cx: &mut TestAppContext) {
        let (ws, cx) = opened(LOG, cx);
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            settle(cx);
            cx.debug_bounds("news-rest").is_some()
        };
        assert!(!press("left", cx) && !press("right", cx));
        assert!(press("enter", cx), "Enter does not go on");
        assert!(press("right", cx), "past the last page");
        assert!(!press("left", cx));
        assert_eq!(up(&ws, cx), 1);
        press("escape", cx);
        assert_eq!(up(&ws, cx), 0);
    }

    /// WHEN the keys are on Back or on the ✕, or another mouse button was pressed on the page, THEN
    /// they go on working: Back twice goes back twice, and the arrows turn the pages from everywhere.
    #[gpui::test]
    fn the_keys_work_from_every_button(cx: &mut TestAppContext) {
        let (ws, cx) = opened(LOG, cx);
        let at = |cx: &mut VisualTestContext| {
            (0..3).find(|i| cx.debug_bounds(DOTS[*i]).is_some_and(|dot| dot.size.width > px(21.0)))
        };
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            settle(cx);
            at(cx)
        };
        assert_eq!(press("enter enter", cx), Some(2));
        assert_eq!(press("shift-tab enter", cx), Some(1));
        assert_eq!(press("enter", cx), Some(0), "the second Enter on Back");
        // From Next, over what there is, to the ✕.
        assert_eq!(press("tab right", cx), Some(1), "no arrows on the ✕");
        let picture = cx.debug_bounds("news-picture").expect("no picture").center();
        cx.simulate_mouse_down(picture, gpui::MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(picture, gpui::MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(press("right", cx), Some(2), "a right click took the keys");
        click("button:news-close", cx);
        assert_eq!(up(&ws, cx), 0, "the ✕ leaves it up");
    }

    const DOTS: [&str; 3] = ["news-dot-0", "news-dot-1", "news-dot-2"];

    /// WHEN it came up by itself THEN a press beside it does not close it: it comes once, and that
    /// press may only have brought the window forward. WHEN the user opened it THEN it does.
    #[gpui::test]
    fn a_press_beside_it_closes_only_what_was_asked_for(cx: &mut TestAppContext) {
        let (ws, cx) = opened(LOG, cx);
        let beside = |cx: &mut VisualTestContext| {
            cx.simulate_click(gpui::point(px(4.0), px(200.0)), Modifiers::none());
            settle(cx);
        };
        beside(cx);
        assert_eq!(up(&ws, cx), 0);
        cx.update(|window, cx| {
            open(&LOG.iter().collect::<Vec<_>>(), Some("0.9.0"), true, window, cx)
        });
        settle(cx);
        beside(cx);
        assert_eq!(up(&ws, cx), 1);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(up(&ws, cx), 0);
    }

    /// WHEN there is one thing to say THEN there are no dots and no Next.
    #[gpui::test]
    fn one_thing_is_one_page(cx: &mut TestAppContext) {
        let (ws, cx) = opened(ONE, cx);
        assert!(cx.debug_bounds("news-dot-0").is_none());
        click("button:news-next", cx);
        assert_eq!(up(&ws, cx), 0);
    }

    /// WHEN the window is low or narrow THEN the card stays in it, its words and its buttons too.
    #[gpui::test]
    fn a_small_window_has_all_of_it(cx: &mut TestAppContext) {
        let (_ws, cx) = opened(LOG, cx);
        for (wide, high) in [(640.0, 420.0), (1400.0, 900.0), (760.0, 300.0)] {
            cx.simulate_resize(gpui::size(px(wide), px(high)));
            settle(cx);
            let card = cx.debug_bounds("whats-new").expect("no card");
            let next = cx.debug_bounds("button:news-next").expect("no Next");
            assert!(card.top() >= px(0.0) && card.bottom() <= px(high), "{wide}x{high}: {card:?}");
            assert!(card.left() >= px(0.0) && card.right() <= px(wide), "{wide}x{high}: {card:?}");
            assert!(next.bottom() <= card.bottom() && next.right() <= card.right());
        }
    }

    /// Every picture reads and has the size they are made in, and belongs to a note there is: a
    /// title that changed would take its page away without a word.
    #[test]
    fn every_picture_has_its_note() {
        let titles: Vec<&str> =
            CHANGELOG.iter().flat_map(|release| release.notes).map(|note| note.title).collect();
        for (title, webp) in PICTURES {
            assert!(titles.contains(title), "no note is called {title:?}");
            let size = drawn(webp).expect("it does not read").size(0);
            assert_eq!((size.width.0, size.height.0), (1400, 838), "{title}");
        }
        assert!(PICTURES.len() <= MOST_PAGES);
    }

    /// Two lines are the most a page has room for, and a heading has one.
    #[test]
    fn a_page_says_it_in_short() {
        let notes = CHANGELOG.iter().flat_map(|release| release.notes);
        for note in notes.filter(|note| picture_of(note).is_some()) {
            assert!(note.title.chars().count() <= 48, "{}", note.title);
            assert!(note.body.is_some_and(|body| body.chars().count() <= 100), "{}", note.title);
        }
    }
}
