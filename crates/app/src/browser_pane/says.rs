//! What the user says on a page an agent wrote: a click on an answer it offers (`data-say`), on a
//! note's pin, Esc. The app's script in the page waits for the next one (`says.js`), in a world of its
//! own; what it tells is judged by [`trunkr_core::own_page`]. An answer goes to the page's own chat as
//! plain text, and is never sent.

use std::future::Future;

use gpui::FutureExt as _;
use trunkr_chat::page_notes::PageNotes;
use trunkr_core::own_page::go_on_from;
#[cfg(any(page, test))]
use trunkr_core::own_page::{Heard, answer, heard};

use super::own::{DRAWS_WITHIN, SAYS_WITHIN};
use super::*;

/// What goes from a page to the conversation it is from, by the user's click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Words {
    /// An answer the page offered: the button it was, and whether the mouse clicked it.
    Answer { text: String, button: u32, by_mouse: bool },
    /// That it is to go on from this version.
    GoOn(String),
    /// The user's notes on it.
    Notes(PageNotes),
}

impl Words {
    pub fn text(&self) -> String {
        match self {
            Words::Answer { text, .. } | Words::GoOn(text) => text.clone(),
            Words::Notes(notes) => notes.text(),
        }
    }

    /// Whether the user is at the mouse: the keys may go to the message then, and no Enter that is
    /// still down in the page's own field sends it.
    pub fn by_mouse(&self) -> bool {
        !matches!(self, Words::Answer { by_mouse: false, .. })
    }
}

/// `says.js`, called for `act`.
#[cfg_attr(not(any(page, test)), allow(dead_code))]
pub(super) fn script(act: &str, arg: &Value) -> String {
    let says = include_str!("says.js");
    format!("{says}({}, {arg})", Value::from(act))
}

impl BrowserPane {
    /// Waits for what the user does on the page for the app, as long as this page is there.
    #[cfg(page)]
    pub(super) fn hear_own(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = &mut self.own else { return };
        own.hears += 1;
        let (hears, file) = (own.hears, own.file.clone());
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let still = this.own.as_ref().is_some_and(|own| own.hears == hears);
                    let used = this.own.as_ref().is_some_and(|own| own.used);
                    still.then(|| this.run_own("hear", used.into()))
                });
                let Ok(Some(next)) = next else { return };
                let Some(said) = next.await else { return };
                let goes_on = this.update_in(cx, |this, window, cx| {
                    let own = this.own.as_ref().filter(|own| own.hears == hears);
                    let still = own.is_some();
                    // On its way to another page it is that one already, and this is no word of it.
                    if own.is_some_and(|own| own.file == file)
                        && let Some(heard) = heard(&said)
                    {
                        this.own_said(heard, window, cx);
                    }
                    still && said != "null"
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The user did something on the page that is for the app.
    #[cfg(any(page, test))]
    pub(super) fn own_said(&mut self, said: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match said {
            Heard::Escape => self.back_to_chat(cx),
            Heard::Say(say) => {
                let title = self.own.as_ref().map(|own| own.title()).unwrap_or_default();
                let Some(text) = answer(&title, &say) else { return };
                let (button, by_mouse) = (say.button, say.by_mouse);
                self.say(Words::Answer { text, button, by_mouse }, cx);
            }
            Heard::Pin(id) => self.open_note(id, false, window, cx),
            Heard::Used(used) => self.own.iter_mut().for_each(|own| own.used = used),
        }
    }

    /// "Go on from this one", on an older version.
    pub(super) fn go_on_from_this(&mut self, cx: &mut Context<Self>) {
        if let Some((at, _)) = self.own.as_ref().and_then(|own| own.version()) {
            self.go_on_from_version(at, cx);
        }
    }

    pub(super) fn go_on_from_version(&mut self, number: usize, cx: &mut Context<Self>) {
        let Some(own) = &self.own else { return };
        if let Some(version) = own.page.as_ref().and_then(|page| page.words_for(number)) {
            self.say(Words::GoOn(go_on_from(&own.title(), &version)), cx);
        }
    }

    /// `words` go to the page's conversation; where nobody knows that, the user hears it.
    pub(super) fn say(&self, words: Words, cx: &mut Context<Self>) {
        if let Some(own) = &self.own {
            cx.emit(BrowserEvent::Words { page: own.page.clone().map(Box::new), words });
        }
    }

    /// The page's words are in the message: its button shows that it was taken.
    pub(crate) fn words_are_there(&mut self, words: &Words, cx: &mut Context<Self>) {
        match words {
            Words::Answer { button, .. } => self.tell_own("took", (*button).into(), cx),
            Words::GoOn(_) => {}
            Words::Notes(_) => self.notes_are_there(cx),
        }
    }

    /// "Back to the chat", where the page has the whole tab. What the user wrote on it stays.
    pub(crate) fn back_to_chat(&mut self, cx: &mut Context<Self>) {
        if self.own.as_ref().is_some_and(|own| own.back.is_some()) {
            self.leaves(|keep| BrowserEvent::BackToChat { keep }, cx);
        }
    }

    /// Tells the workspace what the user wants that may close the page, once it is known whether
    /// something of theirs is on it.
    pub(super) fn leaves(
        &self,
        event: impl FnOnce(bool) -> BrowserEvent + 'static,
        cx: &mut Context<Self>,
    ) {
        let now = self.ask_own("now", Value::Null, cx);
        cx.spawn(async move |this, cx| {
            let now = now.await.and_then(|now| trunkr_core::own_page::now(&now));
            let wrote = now.is_some_and(|now| now.wrote);
            let _ = this.update(cx, |_, cx| cx.emit(event(wrote)));
        })
        .detach();
    }

    /// Runs the app's script in the page for `act`; what comes is its answer, `None` once nobody will
    /// give one.
    pub(super) fn run_own(
        &self,
        act: &'static str,
        arg: Value,
    ) -> impl Future<Output = Option<String>> + use<> {
        let (tx, rx) = async_channel::bounded(1);
        #[cfg(test)]
        if let Some(own) = &self.own {
            own.fake.asked.borrow_mut().push((act, arg.clone()));
            let answer = own.fake.says.borrow_mut().remove(act);
            if let Some(answer) = answer {
                let _ = tx.try_send(Some(answer));
            }
        }
        #[cfg(page)]
        if let Some(page) = &self.page {
            let done = move |answer| {
                let _ = tx.try_send(answer);
            };
            let js = match act {
                "pick" | "end" => pick::script(act),
                "pins" | "follow" => notes::script(act, &arg),
                _ => script(act, &arg),
            };
            page.run(&js, Box::new(done));
        }
        #[cfg(not(page))]
        let _ = (&tx, act, arg);
        async move { rx.recv().await.ok().flatten() }
    }

    /// [`Self::run_own`] for what the page has to answer soon.
    pub(super) fn ask_own(
        &self,
        act: &'static str,
        arg: Value,
        cx: &App,
    ) -> impl Future<Output = Option<String>> + use<> {
        let within = if act == "place" { DRAWS_WITHIN } else { SAYS_WITHIN };
        let answer = self.run_own(act, arg).with_timeout(within, cx.background_executor());
        async move { answer.await.ok().flatten() }
    }

    /// The same for what nobody waits for.
    pub(super) fn tell_own(&self, act: &'static str, arg: Value, cx: &App) {
        let told = self.run_own(act, arg);
        cx.background_executor().spawn(async move { drop(told.await) }).detach();
    }
}
