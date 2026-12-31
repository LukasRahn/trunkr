//! What the user sees of an agent on its way back after a restart: at a terminal a line under it
//! while it goes on, in a chat the quiet line in the conversation (`crate::chat_pane::back`). One
//! that waits for them says why under its pane, terminal and chat alike, with "Go on" and a way to
//! leave it at rest. Where the pane says the reason itself, with what helps there, it has no such
//! line: signing in, starting again, letting a command run.

use std::time::Duration;

use gpui::{AnyElement, App, Context, SharedString, WeakEntity, Window, div, prelude::*, px};
use trunkr_chat::model::Phase;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_pulse::come_back::Why;
use trunkr_pulse::come_back::words::seen;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{Button, IconButton, IconKind, Pressed, Size, Tip, hsla, overflows};

use super::super::Workspace;
use super::super::failover::bar;
use super::super::pulse::state_mark;
use super::Step;
use crate::icons::{self, PaneMark};

/// How long the line under a terminal says that its agent goes on, once it works: long enough to
/// stop it.
pub(super) const FRESH: Duration = Duration::from_secs(60);

/// What the line under a pane says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::workspace) enum Line {
    GoesOn,
    Waits(Why),
}

/// How it stands with an agent that was at work when the last run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace) enum Since {
    Waits(SharedString),
    GoesOn,
    /// It went on and has got done, and nobody has looked.
    Done,
}

/// One of those as Home lists it.
pub(in crate::workspace) struct Came {
    pub(in crate::workspace) id: PaneId,
    pub(in crate::workspace) name: SharedString,
    pub(in crate::workspace) place: String,
    pub(in crate::workspace) icon: PaneMark,
    pub(in crate::workspace) since: Since,
    /// "Go on" helps it, and does not take what stands at its pane.
    pub(in crate::workspace) may_go_on: bool,
}

impl Workspace {
    /// Those that were at work when the last run ended, for as long as there is something to say of
    /// them: who waits for the user first, then who goes on, then who has got done.
    pub(in crate::workspace) fn since_restart(&self, cx: &App) -> Vec<Came> {
        let of = |id: PaneId, since: Since, may_go_on: bool| Came {
            id,
            name: self.pane_label(id, cx),
            place: self.place_label(id, cx),
            icon: self.pane_mark(id, cx),
            since,
            may_go_on,
        };
        let mut all: Vec<Came> = Vec::new();
        for (id, comes) in self.who_comes_back() {
            all.extend(match comes.step {
                Step::RanOn | Step::Stops => None,
                Step::InLine => Some(of(id, Since::GoesOn, false)),
                // It may ask on its way: whether it may work in the folder, or run something.
                Step::Told(_) | Step::Goes => Some(of(id, self.goes_or_asks(id, cx), false)),
                Step::Asked => {
                    Some(of(id, Since::Waits("Its question is open again".into()), false))
                }
                Step::Waits(why) if self.limit_holds(id) => {
                    let line = self.waits_line(id, cx).unwrap_or_else(|| why.line().into());
                    Some(of(id, Since::Waits(line.into()), false))
                }
                Step::Waits(why) => {
                    let line = self.waits_words(id).map_or(why.line(), |(line, _)| line);
                    let own = matches!(why, Why::Command | Why::SignedOut);
                    let own = own && self.says_it_itself(id, why, cx);
                    Some(of(id, Since::Waits(line.into()), !own))
                }
            });
        }
        let mut went: Vec<PaneId> = self.comes_back.went.iter().copied().collect();
        went.sort_unstable();
        for id in went.into_iter().filter(|id| self.panes.contains_key(id)) {
            let since = match self.pane_state(id, cx) {
                Some(AgentState::Working | AgentState::NeedsYou) => self.goes_or_asks(id, cx),
                _ => Since::Done,
            };
            all.push(of(id, since, false));
        }
        all.sort_by_key(|one| match one.since {
            Since::Waits(_) => 0,
            Since::GoesOn => 1,
            Since::Done => 2,
        });
        all
    }

    /// Of one that goes on: whether it needs the user meanwhile.
    fn goes_or_asks(&self, id: PaneId, cx: &App) -> Since {
        match self.pane_state(id, cx) {
            Some(AgentState::NeedsYou) => Since::Waits(AgentState::NeedsYou.word().into()),
            _ => Since::GoesOn,
        }
    }

    /// The user looked at pane `id`, or read on Home how all of them (`None`) stand: that one got
    /// done is no news any more.
    pub(in crate::workspace) fn read_who_went(&mut self, id: Option<PaneId>) {
        match id {
            Some(id) => _ = self.comes_back.went.remove(&id),
            None => self.comes_back.went.clear(),
        }
    }

    /// Why the agent of pane `id` rests since the restart, until the user lets it go on.
    pub(in crate::workspace) fn waits_since_restart(&self, id: PaneId) -> Option<Why> {
        match self.comes_back.who.get(&id)?.step {
            Step::Waits(why) => Some(why),
            _ => None,
        }
    }

    /// Whether the agent of pane `id` is still to go on, or was only just told to.
    pub(in crate::workspace) fn is_to_go_on(&self, id: PaneId) -> bool {
        let step = self.comes_back.who.get(&id).map(|comes| comes.step);
        matches!(step, Some(Step::InLine | Step::Told(_)))
    }

    /// The same in words, and since when (`mono_ms`). Not while its plan's limit is known to hold:
    /// that has words of its own (`Workspace::limit_line`).
    pub(in crate::workspace) fn waits_words(&self, id: PaneId) -> Option<(&'static str, u64)> {
        let why = self.waits_since_restart(id)?;
        let since = self.comes_back.who.get(&id)?.since;
        let limit = self.panes.get(&id).map(|pane| &pane.limit).filter(|_| why == Why::Limit);
        // One that was promised to go on then needs nobody.
        let promised = limit.is_some_and(|limit| limit.goes_on.is_some());
        let line = match limit.and_then(|limit| limit.met()) {
            Some(Some(until)) if until <= epoch_now_ms() && !promised => "Its plan has room again",
            Some(_) => return None,
            None => why.line(),
        };
        Some((line, since))
    }

    /// Whether pane `id` waits at a limit of its plan that is known to hold still.
    pub(super) fn limit_holds(&self, id: PaneId) -> bool {
        self.waits_since_restart(id) == Some(Why::Limit) && self.waits_words(id).is_none()
    }

    /// Whether pane `id` says itself why its agent waits, with what helps there.
    fn says_it_itself(&self, id: PaneId, why: Why, cx: &App) -> bool {
        let Some(pane) = self.panes.get(&id) else { return true };
        let chat = self.chats.get(&id).map(|chat| chat.read(cx).chat());
        match why {
            Why::Command => pane.held.is_some(),
            Why::SignedOut => chat.is_some_and(|chat| chat.signed_out),
            Why::Folder | Why::Account | Why::Start => {
                pane.refusal.is_some()
                    || pane.account_error.is_some()
                    || chat.is_some_and(|chat| matches!(chat.phase, Phase::Ended(_)))
            }
            _ => false,
        }
    }

    /// What the line under pane `id` says of the restart, if there is one.
    pub(in crate::workspace) fn come_back_line(&self, id: PaneId, cx: &App) -> Option<Line> {
        let comes = self.comes_back.who.get(&id)?;
        let terminal = !self.chats.contains_key(&id);
        match comes.step {
            Step::InLine | Step::Told(_) if terminal => Some(Line::GoesOn),
            Step::Goes if terminal && !comes.known => Some(Line::GoesOn),
            // It is looked up whether it goes on under another account.
            Step::Waits(Why::Limit) if self.failover.contains_key(&id) => None,
            Step::Waits(why) if !self.says_it_itself(id, why, cx) => Some(Line::Waits(why)),
            _ => None,
        }
    }

    /// The button that had the keys is gone: pane `id` has them.
    fn keys_back(&self, id: PaneId, window: &mut Window, cx: &mut App) {
        if let Some(pane) = self.panes.get(&id) {
            window.focus(&pane.view.read(cx).focus_handle().clone(), cx);
        }
    }

    /// The line under a terminal that says its agent goes on ends by itself.
    pub(super) fn line_ends(&self, id: PaneId, cx: &mut Context<Self>) {
        if self.chats.contains_key(&id) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FRESH).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(comes) = ws.comes_back.who.get_mut(&id) {
                    comes.known = comes.step == Step::Goes;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Every chat whose agent is about to go on says so, with what happened.
    pub(super) fn tell_chats(&mut self, cx: &mut Context<Self>) {
        for (&id, chat) in &self.chats {
            let comes = self.comes_back.who.get(&id);
            let comes = comes.filter(|c| matches!(c.step, Step::InLine | Step::Told(_)));
            if comes.is_none() && !chat.read(cx).comes() {
                continue;
            }
            let happened = comes.map(|c| match &c.said {
                Some(said) => said.clone(),
                None => self.told(id, false, cx),
            });
            chat.update(cx, |chat, cx| chat.is_coming(happened, cx));
        }
    }

    /// The line under pane `id`, in its card and in a window of its own.
    pub(in crate::workspace) fn come_back_bar(
        &self,
        id: PaneId,
        t: &ChromeTheme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let line = self.come_back_line(id, cx)?;
        let comes = self.comes_back.who.get(&id)?;
        let told = comes.said.clone().unwrap_or_else(|| self.told(id, false, cx));
        let happened = seen(&told, epoch_now_ms()).unwrap_or_default();
        let this = cx.weak_entity();
        Some(match line {
            Line::GoesOn => goes_on(id, happened, this, t),
            Line::Waits(why) => {
                let line = self.waits_words(id).map_or(why.line(), |(line, _)| line);
                let about = [why.about().unwrap_or_default(), &happened];
                let about: Vec<&str> = about.into_iter().filter(|part| !part.is_empty()).collect();
                waits(id, line, about.join("\n\n"), this, t)
            }
        })
    }
}

/// What the line `line` says at pane `id`, with `about` on hover, behind itself where it is cut.
fn words(id: PaneId, line: &'static str, about: String) -> impl IntoElement {
    let said =
        div().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(line);
    let tip = Tip::made(("back-tip", id), said, move |bounds, window, _| {
        match overflows(line, bounds, window) {
            true => format!("{line}\n\n{about}").trim_end().to_owned().into(),
            false => about.clone().into(),
        }
    });
    tip.flex_1().min_w(px(0.0))
}

/// What a click on the line of pane `id` does; the keys go back to the pane.
fn acts(
    this: &WeakEntity<Workspace>,
    id: PaneId,
    does: fn(&mut Workspace, PaneId, &mut Window, &mut Context<Workspace>),
) -> impl Fn(&Pressed, &mut Window, &mut App) + 'static {
    let this = this.clone();
    move |_, window, cx| {
        let _ = this.update(cx, |ws, cx| {
            does(ws, id, window, cx);
            ws.keys_back(id, window, cx);
        });
    }
}

fn goes_on(
    id: PaneId,
    happened: String,
    this: WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let stop = Button::new(("back-stop", id), "Stop").size(Size::Compact).on_press(acts(
        &this,
        id,
        Workspace::stays_put,
    ));
    bar(t)
        .debug_selector(move || format!("back-{id}"))
        .child(icons::icon(icons::RELOAD, tokens::ICON).flex_none().text_color(hsla(t.text_dim)))
        .child(words(id, "Restarted, going on", happened))
        .child(div().flex_none().debug_selector(move || format!("back-stop-{id}")).child(stop))
        .into_any_element()
}

fn waits(
    id: PaneId,
    line: &'static str,
    about: String,
    this: WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let go = Button::new(("back-go", id), "Go on").size(Size::Compact).on_press(acts(
        &this,
        id,
        Workspace::go_on,
    ));
    let go = Tip::new(("back-go-tip", id), "It looks at what is done first", go);
    let rest = IconButton::close(("back-rest", id), IconKind::Close).on_press(acts(
        &this,
        id,
        Workspace::stays_put,
    ));
    let rest = Tip::new(("back-rest-tip", id), "Leave it at rest", rest);
    bar(t)
        .debug_selector(move || format!("back-{id}"))
        .text_color(hsla(t.text))
        .child(state_mark(AgentState::NeedsYou, t.bg, 8.0, t))
        .child(words(id, line, about))
        .child(div().flex_none().debug_selector(move || format!("back-go-{id}")).child(go))
        .child(div().flex_none().debug_selector(move || format!("back-rest-{id}")).child(rest))
        .into_any_element()
}
