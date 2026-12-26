//! Signing in to a server at an address: what it wants is asked first, the card says who wants the
//! user to sign in, and where else that is, and only on their click the browser opens there. The card
//! goes once the sign-in is kept, and the server's row says the rest.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, ClipboardItem, Context, Div, FocusHandle, SharedString, Window, div, prelude::*, px,
};
use trunkr_account::mcp_sign_in::{ITSELF, LATER, Offer, discover, host};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::mcp_library::Server;
use trunkr_ui::{Button, ButtonVariant, CardHandle, CardOptions, chrome, hsla, open_card};

use super::tagged;
use crate::mcp_library as app;
use crate::mcp_sign_in::{self, beside, sign_ins};

/// As wide as a question's.
const WIDTH: f32 = 440.0;

/// Where a sign-in stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The server is asked what it wants.
    Asking,
    /// It wants this one, if the user agrees.
    Agree(Box<Offer>),
    /// The way for the browser is made ready.
    Opening,
    /// The browser is at this page.
    Away(String),
    /// There is none to be had, and why.
    Over(String),
}

pub(super) struct SignInCard {
    server: Server,
    pub(super) step: Step,
    /// The page's address was copied.
    copied: bool,
    /// Stops the wait for the browser.
    cancel: Arc<AtomicBool>,
    focus: FocusHandle,
    go: FocusHandle,
    card: Option<CardHandle>,
}

/// The user's "Sign in…" on `server`.
pub(super) fn ask(server: Server, window: &mut Window, cx: &mut App) {
    let title = format!("Sign in to {}", server.name);
    let view = cx.new(|cx| SignInCard {
        server,
        step: Step::Asking,
        copied: false,
        cancel: Arc::default(),
        focus: cx.focus_handle(),
        go: cx.focus_handle().tab_stop(true),
        card: None,
    });
    let (focus, cancel) = view.read_with(cx, |card, _| (card.focus.clone(), card.cancel.clone()));
    let options = CardOptions {
        title: title.into(),
        content: view.clone().into(),
        focus,
        width: WIDTH,
        form: false,
        can_dismiss: None,
        close_button: true,
    };
    let stop = move |_: &mut Window, _: &mut App| cancel.store(true, Ordering::SeqCst);
    let card = open_card(window, cx, options, stop);
    view.update(cx, |view, cx| {
        view.card = card;
        view.look(window, cx);
    });
}

impl SignInCard {
    /// Asks the server which sign-in it wants.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.server.line();
        let found = beside(move || discover(&url));
        cx.spawn_in(window, async move |card, cx| {
            let found = found.recv().await.unwrap_or_else(|_| Err(LATER.into()));
            let _ = card.update_in(cx, |card, window, cx| {
                card.step = match found {
                    Ok(Some(offer)) => {
                        if card.focus.is_focused(window) {
                            window.focus(&card.go, cx);
                        }
                        Step::Agree(Box::new(offer))
                    }
                    Ok(None) => {
                        app::check(cx, &card.server);
                        Step::Over("It works without a sign-in".into())
                    }
                    Err(why) => Step::Over(why),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// The user agreed: the browser opens, and what it brings back is kept.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(all) = sign_ins(cx) else {
            self.step = Step::Over("No data folder here: the sign-in can't be kept".into());
            return cx.notify();
        };
        let Step::Agree(offer) = std::mem::replace(&mut self.step, Step::Opening) else { return };
        cx.notify();
        // The button with the keys goes; Esc still closes the card.
        window.focus(&self.focus, cx);
        let (id, url, cancel) = (self.server.id.clone(), self.server.line(), self.cancel.clone());
        let server = self.server.clone();
        let (said, page) = async_channel::bounded(1);
        let done = beside(move || {
            let open = |page: &str| drop(said.send_blocking(page.to_owned()));
            all.sign_in(&id, &url, *offer, &cancel, open)
        });
        cx.spawn_in(window, async move |card, cx| {
            if let Ok(page) = page.recv().await {
                let _ = card.update(cx, |card, cx| {
                    // Closed meanwhile, it opens nothing.
                    if !card.cancel.load(Ordering::SeqCst) {
                        open_page(&page, cx);
                        card.step = Step::Away(page);
                        cx.notify();
                    }
                });
            }
            let done = done.recv().await.unwrap_or_else(|_| Err(LATER.into()));
            if done.is_ok() {
                // Kept is kept, a card that was closed at the last moment too.
                let _ = cx.update(|_, cx| mcp_sign_in::signed_in(cx, &server));
            }
            let _ = card.update_in(cx, |card, window, cx| match done {
                Ok(()) => card.close(window, cx),
                Err(why) => {
                    card.step = Step::Over(why);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close(&self, window: &mut Window, cx: &mut App) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(card) = &self.card {
            card.close(window, cx);
        }
    }

    /// The card's words, and whether they are of something that went wrong.
    pub(super) fn line(&self) -> (String, bool) {
        let server = host(&self.server.line());
        match &self.step {
            Step::Asking => (format!("Asking {server}\u{2026}"), false),
            Step::Agree(offer) => (agree_line(&server, &offer.host()), false),
            Step::Opening => ("Opening your browser\u{2026}".into(), false),
            Step::Away(_) => ("Finish in your browser".into(), false),
            Step::Over(why) => (why.clone(), why != ITSELF),
        }
    }

    fn buttons(&self, cx: &mut Context<Self>) -> Div {
        let row = div().flex().justify_end().gap(px(tokens::SPACE_SM));
        let over = matches!(self.step, Step::Over(_));
        let away = Button::new("sign-in-cancel", if over { "Close" } else { "Cancel" });
        let away = away.on_press(cx.listener(|card, _, window, cx| card.close(window, cx)));
        let row = row.child(tagged("sign-in-cancel", away));
        let next = match &self.step {
            Step::Away(page) => {
                let page = page.clone();
                let label = if self.copied { "Copied" } else { "Copy link" };
                let copy = Button::new("sign-in-copy", label);
                let copy = copy.on_press(cx.listener(move |card, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(page.clone()));
                    card.copied = true;
                    cx.notify();
                }));
                Some(tagged("sign-in-copy", copy))
            }
            Step::Over(_) => None,
            step => {
                let open = Button::new("sign-in-open", "Open browser");
                let open = open.variant(ButtonVariant::Primary).focus_handle(&self.go);
                let open = open.disabled(!matches!(step, Step::Agree(_)));
                let open = open.on_press(cx.listener(|card, _, window, cx| card.go(window, cx)));
                Some(tagged("sign-in-open", open))
            }
        };
        row.children(next)
    }
}

impl Render for SignInCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: ChromeTheme = *chrome(cx);
        let (line, bad) = self.line();
        let line = div()
            .debug_selector(|| "sign-in-line".into())
            .text_size(px(tokens::UI_FONT_MD))
            .line_height(gpui::relative(1.5))
            .text_color(hsla(if bad { t.warning } else { t.text_dim }))
            .child(SharedString::from(line));
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .child(line)
            .child(self.buttons(cx))
    }
}

/// What the user agrees to when `server` has them sign in at `at`. A server names any place it likes
/// for that, and the page there speaks of Trunkr alone: who can act there afterwards is said here.
pub(super) fn agree_line(server: &str, at: &str) -> String {
    match server == at {
        true => format!("{server} wants you to sign in."),
        false => format!("{server} gets what you allow at {at}."),
    }
}

/// The sign-in's page in the user's browser. A debug build's check run gets its address in a file
/// instead (`TRUNKR_SIGN_IN_PAGE`), where no browser is to open.
fn open_page(page: &str, cx: &App) {
    let file = std::env::var_os("TRUNKR_SIGN_IN_PAGE").filter(|_| cfg!(debug_assertions));
    match file {
        Some(file) => {
            if let Err(e) = std::fs::write(file, page) {
                log::warn!("mcp library: the sign-in's page was not written: {e}");
            }
        }
        None => cx.open_url(page),
    }
}
