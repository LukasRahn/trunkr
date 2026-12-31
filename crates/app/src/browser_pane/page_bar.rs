//! The bar over a page an agent wrote, in the place of the web's: which conversation it is from, its
//! versions, and what one does with it. It has no address and no search, as the page has neither. What
//! the row has no room for goes into More, in [`page_fit`]'s order.

use trunkr_chat::when;
use trunkr_core::own_page::{PageFit, page_fit};
use trunkr_core::page_keys::PageKey;
use trunkr_ui::ButtonVariant;

use super::bar::{BUTTON, GAP, MakeRow, PAD, bar_button, menu_button, with_key};
use super::own::{Back, Home, Own};
use super::*;
use crate::page_rows;
use crate::pane::PageWay;

/// The least the conversation's name takes, and the versions with their two arrows.
const TALK_LEAST: f32 = 110.0;
const VERSIONS: f32 = 94.0;
const ARROW: f32 = 22.0;
/// Under this the words for a newer version are its number alone, and the way back has no words.
const ROOMY: f32 = 430.0;

impl BrowserPane {
    /// The bar's row for a page of an agent's, in a bar with `inner` room.
    pub(super) fn own_row(&self, inner: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let Some(own) = &self.own else { return div() };
        let roomy = inner >= ROOMY;
        let back = own.back.as_ref().map(|back| self.back_button(back, roomy, t, cx));
        let news = own.news.then(|| self.news_button(own, roomy, cx));
        // What is always there takes its room first.
        let taken = f32::from(back.is_some()) * if roomy { 130.0 } else { BUTTON + GAP }
            + f32::from(news.is_some()) * if roomy { 150.0 } else { 90.0 };
        let has = PageFit {
            size: true,
            before: self.can_compare(),
            talk: !matches!(own.home, Home::Unknown),
            point: picks(),
            versions: own.version().is_some_and(|(_, of)| of > 1),
        };
        let fit = page_fit(inner - taken, has, BUTTON, GAP, TALK_LEAST, VERSIONS);
        let talk = fit.talk.then(|| self.talk_chip(own, t, cx));
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(GAP))
            .px(px(PAD))
            .children(back)
            .child(div().flex_1().min_w(px(0.0)).flex().children(talk))
            .children(news)
            .children(fit.versions.then(|| self.versions(own, t, cx)))
            .children(fit.point.then(|| self.pick_button(t, cx)))
            .children(fit.before.then(|| self.before_button(t, cx)))
            .children(fit.size.then(|| self.preview_button(t, cx)))
            .child(self.own_more(fit, has, t, cx))
    }

    fn back_button(
        &self,
        Back { label, tip }: &Back,
        roomy: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tip = SharedString::from(format!("{tip} (Esc)"));
        let back = cx.listener(|this, _: &Pressed, _, cx| this.back_to_chat(cx));
        if !roomy {
            return bar_button("own-back", icons::BACK, tip, true, t.text, t, back);
        }
        let chip = div()
            .id("own-back")
            .debug_selector(|| "own-back".into())
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .pl(px(4.0))
            .pr(px(8.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .whitespace_nowrap()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icon(icons::BACK, 14.0).flex_none().text_color(hsla(t.text_dim)))
            .child(*label);
        let chip = pressable("own-back", chip, tokens::RADIUS_XS, back);
        Tip::new("own-back-tip", tip, chip).flex_none().into_any_element()
    }

    /// Which conversation the page is from: a click goes to its answer. One no pane has can be opened.
    fn talk_chip(&self, own: &Own, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let opens = cx.listener(|this, _: &Pressed, _, cx| this.go_to_answer(cx));
        let line =
            |text: SharedString| cut_text("own-talk-name", text).text_size(px(tokens::UI_FONT_SM));
        let chip = div()
            .id("own-talk")
            .debug_selector(|| "own-talk".into())
            .flex()
            .items_center()
            .min_w(px(0.0))
            .gap(px(6.0))
            .h(px(24.0))
            .px(px(6.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .font_family(ui_font())
            .text_color(hsla(t.text_dim));
        match &own.home {
            Home::Unknown => div().into_any_element(),
            Home::There { name, mark } => {
                let at = own.page.as_ref().and_then(|page| {
                    let its = page.versions().iter().find(|version| version.file == own.file)?;
                    when::short(its.at, trunkr_core::clock::epoch_now_ms())
                });
                let text = at.map_or(name.clone(), |at| format!("{name}, {at}").into());
                let chip = chip
                    .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
                    .child(div().flex_none().child(mark.draw_own(14.0, t.text_dim, t)))
                    .child(line(text));
                let chip = pressable("own-talk", chip, tokens::RADIUS_XS, opens);
                let tip = "Go to its answer";
                Tip::new("own-talk-tip", tip, chip).min_w(px(0.0)).into_any_element()
            }
            Home::Closed { opens: may } => {
                let chip = chip.child(line("Its agent is closed".into()));
                let open = may.then(|| {
                    let open = Button::new("own-open", "Open it").size(Size::Compact);
                    div().flex_none().child(open.variant(ButtonVariant::Text).on_press(opens))
                });
                let both = div().flex().items_center().min_w(px(0.0)).child(chip).children(open);
                both.into_any_element()
            }
        }
    }

    /// A newer version came and waits for a click.
    fn news_button(&self, own: &Own, roomy: bool, cx: &mut Context<Self>) -> AnyElement {
        let of = own.version().map_or(0, |(_, of)| of);
        let label = if roomy { format!("Version {of} is there") } else { format!("Version {of}") };
        let show = cx.listener(|this, _: &Pressed, window, cx| this.show_newest(window, cx));
        let button = Button::new("own-news", label).size(Size::Compact).on_press(show);
        let tip = "Show it. This one stays under \u{2039}";
        Tip::new("own-news-tip", tip, button).flex_none().into_any_element()
    }

    /// `‹ 2 of 3 ›`
    fn versions(&self, own: &Own, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (at, of) = own.version().unwrap_or((1, 1));
        let arrow = |id: &'static str, glyph: &'static str, tip: &str, by: isize| {
            let key = if by < 0 { PageKey::Back } else { PageKey::Forward };
            let tip = with_key(tip, key, cx);
            let there = if by < 0 { at > 1 } else { at < of };
            let button = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(ARROW))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .text_size(px(16.0))
                .text_color(hsla(t.text_dim))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
            if !there {
                return button.opacity(0.35).child(glyph).into_any_element();
            }
            let step = cx.listener(move |this, _: &Pressed, window, cx| {
                this.step_version(by, window, cx);
            });
            let button = button.hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)));
            let button = button.child(Tip::new((id, 1usize), tip, div().px(px(6.0)).child(glyph)));
            pressable(id, button, tokens::RADIUS_XS, step).into_any_element()
        };
        let (back, on) = (
            arrow("own-older", "\u{2039}", "The version before", -1),
            arrow("own-newer", "\u{203a}", "The next version", 1),
        );
        div()
            .flex_none()
            .flex()
            .items_center()
            .font_family(ui_font())
            .child(back)
            .child(
                div()
                    .debug_selector(|| "own-version".into())
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .whitespace_nowrap()
                    .child(format!("{at} of {of}")),
            )
            .child(on)
    }

    fn before_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let colour = if self.compares() { t.accent } else { t.text_dim };
        let press = cx.listener(|this, _: &Pressed, window, cx| this.toggle_compare(window, cx));
        let tip = "Compare with the version before";
        bar_button("own-before-button", icons::COMPARE, tip.into(), true, colour, t, press)
    }

    fn own_more(
        &self,
        fit: PageFit,
        has: PageFit,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = cx.listener(move |this, _: &Pressed, window, cx| {
            let (at, items) = (window.mouse_position(), this.own_items(fit, has, cx));
            open_dropdown(window, cx, MenuFamily::Floating, at, items);
        });
        menu_button("own-more", icons::MORE, "More".into(), true, t.text_dim, t, open)
    }

    /// The More menu of a page of an agent's: what gave way, then what one does with this version,
    /// how it is seen, and what every page has.
    fn own_items(&self, fit: PageFit, has: PageFit, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(own) = &self.own else { return Vec::new() };
        let (this, ways) = (cx.entity().downgrade(), self.own_ways(cx));
        let act = |label: &'static str, key: Option<PageKey>, f: super::bar::Act| {
            let this = this.clone();
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |pane, cx| f(pane, window, cx));
            });
            match key.and_then(|key| super::bar::chord_of(key, cx)) {
                Some(chord) => item.right(chord),
                None => item,
            }
        };
        let (at, of) = own.version().unwrap_or((1, 1));
        let mut first = Vec::new();
        if has.versions && !fit.versions {
            let before = act("The version before", Some(PageKey::Back), |p, window, cx| {
                p.step_version(-1, window, cx);
            });
            let next = act("The next version", Some(PageKey::Forward), |p, window, cx| {
                p.step_version(1, window, cx);
            });
            first.push(if at > 1 { before } else { before.disabled() }.icon(icons::BACK));
            first.push(if at < of { next } else { next.disabled() }.icon(icons::FORWARD));
        }
        if has.point && !fit.point {
            let takes = self.takes_notes();
            let label = if takes { "Point at what should change" } else { "Pick an element" };
            let point = act(label, Some(PageKey::Pick), |p, window, cx| {
                p.toggle_pick(window, cx);
            });
            first.push(point.icon(icons::PICK));
        }
        if has.before && !fit.before {
            let before = act("Compare with the version before", None, |p, window, cx| {
                p.toggle_compare(window, cx);
            });
            first.push(before.icon(icons::COMPARE));
        }
        if !fit.size {
            let now = self.state.device.unwrap_or(Device::Fit).label();
            let sizes = MenuItem::submenu("Preview size", self.preview_items(cx));
            first.push(sizes.icon(icons::DEVICES).right(now));
        }
        let mut talk = Vec::new();
        if at < of && !matches!(own.home, Home::Unknown) {
            let go = act("Go on from this one", None, |p, _, cx| p.go_on_from_this(cx));
            talk.push(go.icon(icons::TURN).tip("Writes that into your message"));
        }
        if !matches!(own.home, Home::Unknown | Home::Closed { opens: false }) {
            let to = act("Go to its answer", None, |p, _, cx| p.go_to_answer(cx));
            talk.push(to.icon(icons::CHAT));
        }
        let groups = [first, talk, self.own_view_items(&act, cx), ways];
        let mut items = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !items.is_empty() && !matches!(group.first(), Some(MenuItem::Separator)) {
                items.push(MenuItem::Separator);
            }
            items.extend(group);
        }
        if DEV_TOOLS && !self.shown.url.is_empty() {
            let tools = act("Developer tools", Some(PageKey::DevTools), |p, _, _| p.dev_tools());
            items.extend([MenuItem::Separator, tools.icon(icons::CODE)]);
        }
        items
    }

    fn own_view_items(&self, act: MakeRow, cx: &App) -> Vec<MenuItem> {
        let mut items = self.view_items(act, cx);
        // A page of an agent's makes no sound worth a row.
        items.pop();
        let again =
            act("Reload", Some(PageKey::Reload), |p, window, cx| p.reload_by_user(window, cx));
        items.push(again.icon(icons::RELOAD));
        items
    }

    /// The rows every page has, wherever it shows.
    fn own_ways(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some((own, path)) = self.own.as_ref().zip(self.own_path(cx)) else { return Vec::new() };
        let talk = own.page.as_ref().and_then(|page| page.conversation.as_deref());
        let mut rows = page_rows::of(&path, talk, cx);
        rows.retain(|row| row.way != PageWay::Beside);
        let this = cx.entity().downgrade();
        page_rows::menu(rows, move |row| {
            let (this, path, way) = (this.clone(), path.clone(), row.way);
            let item = MenuItem::item(row.label, move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(BrowserEvent::Way(path.clone(), way)));
            });
            item.icon(row.icon)
        })
    }

    /// To the answer the page stands in; one whose agent is closed opens that.
    fn go_to_answer(&self, cx: &mut Context<Self>) {
        let Some(own) = &self.own else { return };
        let Some(page) = own.page.as_ref().map(|page| page.id.clone()) else { return };
        match own.back.is_some() {
            true => self.leaves(|keep| BrowserEvent::ToAnswer { page, keep }, cx),
            false => cx.emit(BrowserEvent::ToAnswer { page, keep: true }),
        }
    }
}
