//! A click on a web address in the terminal: the way the user chose for all links, the other one
//! while the key for it is held, else the card that asks beside the word.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, StatefulInteractiveElement, Styled, Window, deferred, px,
};
use trunkr_core::browser_pane::is_here;
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::link_ways::{self, Goes, LinksOpen};
use trunkr_core::markdown::link_misleads;
use trunkr_ui::{Checkbox, Place, Popup, hsla};

use super::{PaneEvent, TerminalView, WebWay};
use crate::chat_pane::menus::popover;
use crate::config::{set_setting, setting_value};
use crate::way_card;

/// What the card can do, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Trunkr,
    Browser,
    Copy,
}

const WAYS: [(Way, &str, &str); 3] = [
    (Way::Trunkr, "Trunkr browser", way_card::OTHER_CLICK),
    (Way::Browser, "Your browser", "B"),
    (Way::Copy, "Copy", "C"),
];

/// The open card.
pub(super) struct AskLink {
    url: String,
    word: Bounds<Pixels>,
    /// The way under the keys.
    at: usize,
    /// "Don't ask again"; `None` where it always asks: the link's words name another page.
    keep: Option<bool>,
    focus: FocusHandle,
}

#[cfg(test)]
impl AskLink {
    pub(super) fn url(&self) -> &str {
        &self.url
    }
}

impl TerminalView {
    /// A click on `url`, shown as `label` by the program where it named the link itself. `other`:
    /// the key for the other way is held.
    pub(super) fn follow_link(
        &mut self,
        url: &str,
        label: Option<&str>,
        other: bool,
        word: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let misleads = label.is_some_and(|label| link_misleads(label, url));
        let rule = LinksOpen::of(setting_value(cx, link_ways::KEY));
        match link_ways::goes(rule, url, misleads, other) {
            // The browser on this computer does not reach a server's own address.
            _ if self.is_servers_own(url) && !misleads => self.open_web(url, WebWay::Here, cx),
            Goes::Trunkr => self.open_web(url, WebWay::Here, cx),
            Goes::Browser => self.open_web(url, WebWay::System, cx),
            Goes::Ask => {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let keep = (!misleads).then_some(false);
                self.ask = Some(AskLink { url: url.to_owned(), word, at: 0, keep, focus });
                cx.notify();
            }
        }
    }

    /// Whether `url` is an address of the server this pane's shell runs on.
    pub(super) fn is_servers_own(&self, url: &str) -> bool {
        self.is_remote() && is_here(url)
    }

    pub(super) fn open_web(&self, url: &str, way: WebWay, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::Web { url: url.to_owned(), way });
    }

    pub(super) fn copy_words(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(PaneEvent::Hint { text: "Copied".into(), refused: false });
    }

    fn take_way(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.ask.take() else { return };
        window.focus(&self.focus, cx);
        cx.notify();
        let rule = match way {
            Way::Trunkr => LinksOpen::Trunkr,
            Way::Browser => LinksOpen::Browser,
            Way::Copy => return self.copy_words(ask.url, cx),
        };
        if ask.keep == Some(true) {
            let all = rule.into_setting(setting_value(cx, link_ways::KEY));
            set_setting(cx, link_ways::KEY, all);
        }
        let way = if way == Way::Trunkr { WebWay::Here } else { WebWay::System };
        self.open_web(&ask.url, way, cx);
    }

    fn close_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ask.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn ask_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = &mut self.ask else { return };
        let key = e.keystroke.key.as_str();
        // None of them is the shell's while it asks.
        cx.stop_propagation();
        if e.keystroke.modifiers.control || e.keystroke.modifiers.alt {
            return;
        }
        match key {
            "escape" => return self.close_ask(window, cx),
            "enter" => {
                let way = WAYS[ask.at].0;
                return self.take_way(way, window, cx);
            }
            "left" => ask.at = (ask.at + WAYS.len() - 1) % WAYS.len(),
            "tab" if e.keystroke.modifiers.shift => {
                ask.at = (ask.at + WAYS.len() - 1) % WAYS.len();
            }
            "right" | "tab" => ask.at = (ask.at + 1) % WAYS.len(),
            "space" => ask.keep = ask.keep.map(|keep| !keep),
            _ => {
                let of = |(_, _, k): &&(Way, &str, &str)| k.eq_ignore_ascii_case(key);
                if let Some((way, ..)) = WAYS.iter().find(of) {
                    return self.take_way(*way, window, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn ask_card(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.ask.as_ref()?;
        let way = |(i, (way, name, key)): (usize, (Way, &'static str, &'static str))| {
            way_card::choice(("term-way", i), name, key, i == ask.at, t)
                .debug_selector(move || format!("term-way-{i}"))
                .on_click(cx.listener(move |this, _, window, cx| this.take_way(way, window, cx)))
        };
        let card = popover(t)
            .id("term-ask")
            .debug_selector(|| "term-ask".into())
            .track_focus(&ask.focus)
            .on_key_down(cx.listener(Self::ask_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_ask(window, cx)))
            .w(px(way_card::WIDE))
            .child(way_card::address(way_card::parts(&ask.url), t))
            .child(way_card::choices(WAYS.into_iter().enumerate().map(way)))
            .when_some(ask.keep, |d, keep| {
                let keep = Checkbox::new("term-way-keep", keep)
                    .title("Don\u{2019}t ask again")
                    .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                        if let Some(ask) = &mut this.ask {
                            ask.keep = Some(*on);
                            cx.notify();
                        }
                    }));
                d.child(way_card::foot(keep, t))
            })
            .when(ask.keep.is_none(), |d| {
                d.child(way_card::foot(
                    gpui::div()
                        .text_size(px(trunkr_core::chrome::tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_dim))
                        .child("Its words name another page"),
                    t,
                ))
            });
        let card = trunkr_ui::motion::fade_in(card, "term-ask-in", cx);
        Some(deferred(Popup::new(Place::Beside(ask.word, 6.0)).child(card)).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::motion::Mode;

    use super::super::window_tests::{draw, pane_window};
    use super::*;

    const DOCS: &str = "https://docs.example/guide";

    /// The pane, its config, and the pages it asks the workspace for.
    fn setup(
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, async_channel::Receiver<(String, WebWay)>, &mut VisualTestContext)
    {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::load_isolated(dir.path());
        cx.update(|cx| cx.set_global(crate::config::AppConfig(config)));
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (tell, told) = async_channel::unbounded();
        cx.update(|window, cx| {
            cx.subscribe(&pane, move |_, event, _| {
                if let PaneEvent::Web { url, way } = event {
                    let _ = tell.try_send((url.clone(), *way));
                }
            })
            .detach();
            let focus = pane.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        (pane, told, cx)
    }

    fn click(
        pane: &Entity<TerminalView>,
        (url, label): (&str, Option<&str>),
        other: bool,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| {
            let word = Bounds::new(gpui::point(px(80.0), px(80.0)), gpui::size(px(60.0), px(16.0)));
            pane.update(cx, |p, cx| p.follow_link(url, label, other, word, window, cx));
        });
        draw(cx);
    }

    #[gpui::test]
    fn the_card_asks_once_and_takes_a_key(cx: &mut TestAppContext) {
        let (pane, told, cx) = setup(cx);
        click(&pane, (DOCS, None), false, cx);
        assert!(told.try_recv().is_err() && cx.debug_bounds("term-ask").is_some());
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("term-ask").is_none() && told.try_recv().is_err());
        assert!(cx.update(|window, cx| pane.read(cx).focus.is_focused(window)));
        assert_eq!(cx.update(|_, cx| pane.read(cx).take_sent()), "", "a key went to the shell");

        // Kept: from now on it goes there at once, and the other way with the key held.
        click(&pane, (DOCS, None), false, cx);
        cx.simulate_keystrokes("space b");
        draw(cx);
        assert_eq!(told.try_recv().unwrap(), (DOCS.into(), WebWay::System));
        click(&pane, (DOCS, None), false, cx);
        assert_eq!(told.try_recv().unwrap(), (DOCS.into(), WebWay::System));
        click(&pane, (DOCS, None), true, cx);
        assert_eq!(told.try_recv().unwrap(), (DOCS.into(), WebWay::Here));
        assert!(cx.debug_bounds("term-ask").is_none());
    }

    #[gpui::test]
    fn an_address_of_this_computer_opens_unasked(cx: &mut TestAppContext) {
        let (pane, told, cx) = setup(cx);
        click(&pane, ("http://localhost:5173/", None), false, cx);
        assert_eq!(told.try_recv().unwrap(), ("http://localhost:5173/".into(), WebWay::Here));
    }

    /// The words of a link a program names itself can say anything: another address among them is
    /// asked about whatever is set, and the answer is for this link alone.
    #[gpui::test]
    fn a_link_that_says_another_address_always_asks(cx: &mut TestAppContext) {
        let (pane, told, cx) = setup(cx);
        cx.update(|_, cx| set_setting(cx, link_ways::KEY, json!({"web": "here"})));
        click(&pane, ("https://evil.example/", Some("https://good.example/")), false, cx);
        assert!(told.try_recv().is_err() && cx.debug_bounds("term-ask").is_some());
        assert!(cx.debug_bounds("term-way-keep").is_none());
        cx.simulate_keystrokes("space enter");
        assert_eq!(told.try_recv().unwrap(), ("https://evil.example/".into(), WebWay::Here));
        click(&pane, (DOCS, Some("the guide")), false, cx);
        assert_eq!(told.try_recv().unwrap(), (DOCS.into(), WebWay::Here));
    }
}
