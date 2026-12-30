//! Under the message field: where the agent works. And the ring beside Send with its card: how much
//! of the context window is in use, and how the plan stands against the clock.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, Window, deferred, div, point, px,
};
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::placement::Align;
use trunkr_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Place, Popup, Size, Tip, cut_text, hsla,
    menu_anchor, open_dropdown_above,
};

use super::entry::{counts, tokens_words};
use super::marks::{THICK, ring};
use super::menus::popover;
use super::{Card, ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;
use crate::workspace::projects::shown_folder;

const HOUR: u64 = 3_600_000;

/// How full in percent, and the colour that says so.
fn fill(used: u64, size: u64, t: &ChromeTheme) -> (u64, Rgba) {
    let part = (used * 100 / size.max(1)).min(100);
    let colour = match part {
        95.. => t.danger.readable_on(t.bg_elev),
        80.. => t.warning.readable_on(t.bg_elev),
        _ => t.text,
    };
    (part, colour)
}

/// How much of a window of `long` ms has passed when it begins anew at `resets`.
fn passed(resets: u64, long: u64, now: u64) -> f32 {
    let left = resets.saturating_sub(now) as f32 / long as f32;
    (1.0 - left).clamp(0.0, 1.0)
}

impl ChatView {
    pub(super) fn render_ground(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let whole = self.ground.folder.to_string_lossy().into_owned();
        let shown = shown_folder(&whole);
        let part = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .relative()
                .flex()
                .items_center()
                .gap(px(6.0))
                .h(px(22.0))
                .px(px(7.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
        };
        let small = |icon| icons::icon(icon, 13.0).flex_none().text_color(hsla(t.text_faint));
        let folder = part("chat-folder")
            .min_w(px(60.0))
            .flex_shrink(1.0)
            .child(menu_anchor(Align::Left))
            .child(small(icons::FOLDER))
            .child(cut_text("chat-folder-name", shown).min_w(px(0.0)))
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let items = this.folder_menu(cx);
                open_dropdown_above(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let folder = Tip::new("chat-folder-tip", whole, folder).above().min_w(px(0.0));
        let checkout = self.ground.checkout.as_ref().map(|c| {
            let (added, removed) = c.lines;
            let mut tip = c.branch.clone();
            if c.worktree {
                tip += ", a worktree";
            }
            match (c.files, added, removed) {
                (0, ..) => tip += ", nothing to commit",
                (1, a, r) => tip += &format!(", 1 file changed: {a} lines added, {r} removed"),
                (n, a, r) => tip += &format!(", {n} files changed: {a} lines added, {r} removed"),
            }
            let icon = if c.worktree { icons::WORKTREE } else { icons::BRANCH };
            let branch = part("chat-branch")
                .min_w(px(60.0))
                .child(small(icon))
                .child(cut_text("chat-branch-name", c.branch.clone()).min_w(px(0.0)))
                .child(counts(added as usize, removed as usize, t))
                // Files without a line of their own to count: a new picture, a new folder.
                .when(c.files > 0 && added + removed == 0, |d| {
                    d.child(div().flex_none().child(format!("{} new", c.files)))
                })
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::Asks(ChatAsks::Git))));
            Tip::new("chat-branch-tip", tip, branch).above().min_w(px(0.0))
        });
        let worktree = self.ground.checkout.as_ref().is_some_and(|c| c.worktree);
        let wide = self.list.viewport_bounds().size.width > px(480.0);
        div()
            .debug_selector(|| "chat-ground".into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.0))
            .mt(px(tokens::SPACE_SM))
            .mb(px(-6.0))
            .px(px(2.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .overflow_hidden()
            .child(folder)
            .children(checkout)
            .when(worktree && wide, |d| d.child(div().flex_none().pl(px(5.0)).child("worktree")))
            .into_any_element()
    }

    fn folder_menu(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let this = cx.weak_entity();
        let asks = |ask: ChatAsks| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |_, cx| cx.emit(ChatEvent::Asks(ask.clone())));
            }
        };
        let path = self.ground.folder.to_string_lossy().into_owned();
        let show = ChatAsks::File(path.clone(), crate::pane::FileWay::Show);
        let copies = this.clone();
        vec![
            MenuItem::item("Show in folder", asks(show)).icon(icons::FOLDER),
            MenuItem::item("Terminal here", asks(ChatAsks::Terminal(None))).icon(icons::SHELL),
            MenuItem::Separator,
            MenuItem::item("Copy path", move |_, cx| {
                let _ = copies.update(cx, |this, cx| this.copy_text(path.clone(), cx));
            })
            .icon(icons::COPY),
        ]
    }

    /// The ring beside Send; `None` while the agent says nothing of its context.
    pub(super) fn render_ring(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (used, size) = self.chat().context.filter(|(_, size)| *size > 0)?;
        let (part, colour) = fill(used, size, t);
        let at = self.ring_at.clone();
        let button = div()
            .id("chat-context")
            .debug_selector(|| "chat-context".into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(28.0))
            .px(px(6.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .when(part >= 80, |d| {
                d.child(div().text_color(hsla(colour)).child(format!("{part} %")))
            })
            .child(ring(part as f32 / 100.0, colour, t.border_active.with_alpha(0.65)))
            .child(gpui::canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_click(cx.listener(|this, _, window, cx| {
                if matches!(this.card, Some(Card::Context)) {
                    return this.close_card(window, cx);
                }
                this.talk.engine.set_now(epoch_now_ms());
                this.talk.engine.refresh();
                this.changed(cx);
                this.open_card(Card::Context, window, cx);
            }));
        Some(
            Tip::new("chat-context-tip", format!("{part} % of the context in use"), button).above(),
        )
    }

    fn can_summarise(&self) -> bool {
        self.chat().commands.iter().any(|c| c.name == "compact")
    }

    fn summarise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_summarise() && !self.chat().working() {
            self.close_card(window, cx);
            self.tell("/compact", cx);
        }
    }

    pub(super) fn context_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.keystroke.key == "enter" {
            self.summarise(window, cx);
        }
    }

    pub(super) fn render_context(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.chat();
        let (used, size) = chat.context.unwrap_or((0, 1));
        let (part, colour) = fill(used, size, t);
        let left = size.saturating_sub(used);
        let track = t.border_active;
        // A line with what is used on it, and where given the clock as an upright.
        let bar = |part: f32, colour: Rgba, clock: Option<f32>| {
            div()
                .relative()
                .flex_1()
                .h(px(14.0))
                .child(
                    div().absolute().left_0().right_0().top(px(6.0)).h(px(THICK)).bg(hsla(track)),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.0))
                        .h(px(4.0))
                        .w(gpui::relative(part.clamp(0.0, 1.0)))
                        .rounded(trunkr_ui::rpx(2.0))
                        .bg(hsla(colour)),
                )
                .children(clock.map(|at| {
                    div()
                        .absolute()
                        .left(gpui::relative(at.min(0.99)))
                        .top_0()
                        .w(px(THICK))
                        .h_full()
                        .bg(hsla(t.text_dim))
                }))
        };
        let now = epoch_now_ms();
        let plan = [
            ("5 hours", chat.plan.0, chat.resets.0, 5 * HOUR),
            ("7 days", chat.plan.1, chat.resets.1, 7 * 24 * HOUR),
        ];
        let plan: Vec<AnyElement> = plan
            .into_iter()
            .filter_map(|(name, used, resets, long)| {
                let used = used?;
                let resets = resets.filter(|at| *at > now);
                let clock = resets.map(|at| passed(at, long, now));
                let part = f32::from(used) / 100.0;
                let colour = match used {
                    95.. => t.danger.readable_on(t.bg_elev),
                    80.. => t.warning.readable_on(t.bg_elev),
                    _ => t.text,
                };
                let row = div()
                    .flex()
                    .items_center()
                    .h(px(28.0))
                    .child(div().flex_none().w(px(56.0)).text_color(hsla(t.text_dim)).child(name))
                    .child(bar(part, colour, clock))
                    .child(div().flex_none().w(px(44.0)).text_right().child(format!("{used} %")))
                    .child(
                        div()
                            .flex_none()
                            .w(px(112.0))
                            .text_right()
                            .text_color(hsla(t.text_faint))
                            .children(resets.and_then(ahead).map(|at| format!("resets {at}"))),
                    );
                Some(match clock {
                    Some(clock) => {
                        let tip = match part <= clock {
                            true => "Slower than the clock: it lasts",
                            false => "Faster than the clock: it may run out",
                        };
                        Tip::new(name, tip, row).into_any_element()
                    }
                    None => row.into_any_element(),
                })
            })
            .collect();
        let busy = chat.working();
        // The field's: an empty chat has no list to measure.
        let field = self.field_at.get();
        let wide = px(340.0).min(field.size.width);
        let ring = self.ring_at.get();
        let card = popover(t)
            .id("chat-context-card")
            .debug_selector(|| "chat-context-card".into())
            .track_focus(&self.over)
            .on_key_down(cx.listener(Self::card_key))
            .on_mouse_down_out(cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                // The ring's own click closes it.
                if !this.ring_at.get().contains(&e.position) {
                    this.close_card(window, cx);
                }
            }))
            .w(wide)
            .px(px(14.0))
            .py(px(tokens::SPACE_MD))
            .text_size(px(tokens::UI_FONT_XS))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(tokens::UI_FONT_LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(colour))
                            .child(format!("{} left", tokens_words(left))),
                    )
                    .child(div().text_color(hsla(t.text_dim)).child(format!(
                        "{} of {} in use",
                        tokens_words(used),
                        tokens_words(size)
                    ))),
            )
            .child(div().flex().py(px(6.0)).child(bar(part as f32 / 100.0, colour, None)))
            .children(plan)
            .when(self.can_summarise() && self.place.is_none(), |d| {
                let button = Button::new("chat-summarise", "Summarise")
                    .size(Size::Compact)
                    .disabled(busy)
                    .on_press(cx.listener(|this, _, window, cx| this.summarise(window, cx)));
                let button = match part >= 80 {
                    true => button.variant(ButtonVariant::Primary),
                    false => button,
                };
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .mt(px(tokens::SPACE_SM))
                        .pt(px(10.0))
                        .border_t_1()
                        .border_color(hsla(t.border))
                        .child(div().flex_1().text_color(hsla(t.text_dim)).child(if busy {
                            "After this turn"
                        } else {
                            "Keeps the gist, frees the rest"
                        }))
                        .child(button),
                )
            });
        let left = (ring.right() - wide).max(field.left());
        let place = Place::Above(point(left, ring.top() - px(6.0)));
        deferred(Popup::new(place).child(card)).into_any_element()
    }
}

/// A time to come: `17:00`, `Fri 09:00`.
fn ahead(at: u64) -> Option<String> {
    when::ahead(at, epoch_now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN the context opens in a chat with nothing in it yet THEN its card stands in the pane.
    #[gpui::test]
    fn the_context_fits_an_empty_chat(cx: &mut gpui::TestAppContext) {
        let mut chat = super::super::standing::chat(cx);
        chat.cx.simulate_resize(gpui::size(px(390.0), px(600.0)));
        chat.with(|view, _, cx| {
            view.talk.engine.chat_mut().context = Some((60_000, 200_000));
            cx.notify();
        });
        chat.with(|_, window, _| window.refresh());
        let ring = chat.cx.debug_bounds("chat-context").expect("the ring");
        chat.cx.simulate_click(ring.center(), gpui::Modifiers::default());
        chat.with(|_, window, _| window.refresh());
        let card = chat.cx.debug_bounds("chat-context-card").expect("the card");
        let field = chat.with(|view, _, _| view.field_at.get());
        assert!(card.size.width > px(300.0), "{card:?}");
        assert!(card.left() >= field.left() && card.right() <= field.right(), "{card:?}");
    }

    #[test]
    fn the_clock_of_a_plan_runs_from_its_start_to_its_end() {
        let five = 5 * HOUR;
        assert_eq!(passed(10 * HOUR, five, 5 * HOUR), 0.0);
        assert_eq!(passed(10 * HOUR, five, 10 * HOUR), 1.0);
        assert!((passed(10 * HOUR, five, 6 * HOUR) - 0.2).abs() < 0.001);
        assert_eq!(passed(90 * HOUR, five, 0), 0.0, "a window that is still to begin");
    }
}
