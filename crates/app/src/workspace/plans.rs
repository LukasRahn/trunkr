//! What the accounts' plans have left, in one place: a small ring at the sidebar's foot, there once
//! anything is known of a plan, and the card it opens: every account that is signed in, with its
//! limits against the clock, how long it lasts at this pace and how old that reading is.
//!
//! The ring is the account that is closest to its limit, of those the open panes work on. The card
//! reads anew as it opens: Codex is asked as in every list of its accounts, and for Claude Code's the
//! helper asks, as it does around each turn. Nothing of that runs while the card is closed.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, Context, FocusHandle, FontWeight, KeyDownEvent,
    MouseDownEvent, Pixels, ScrollHandle, Task, WeakFocusHandle, Window, deferred, div, point,
    prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_pulse::Agent;
use trunkr_pulse::account_card::time_label;
use trunkr_pulse::accounts::account_key;
use trunkr_pulse::failover::{Candidate, Room};
use trunkr_pulse::plan_pace::{Meter, Pace, meters, pace, since_hit};
use trunkr_pulse::usage::plan::plan_reading_fresh;
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{Place, Popup, ScrollArea, Tip, cut_text, hsla};

use super::Workspace;
use super::auto_account::READABLE;
use super::parts::Part;
use super::settings::Cat;
use super::sidebar::row_button;
use crate::agents;
use crate::chat_pane::{popover, ring};
use crate::icons;

/// The card's width, and what of the window stays free over and under it.
const WIDE: f32 = 348.0;
const FREE: f32 = 140.0;
const PAD: f32 = 14.0;
/// What stands left and right of a limit's bar.
const NAME: f32 = 50.0;
const USED: f32 = 38.0;
const RESETS: f32 = 104.0;
/// Why an account's reading stays old.
const ASLEEP: &str = "Read again with the agent's next turn on this account";
/// How often an open card looks at the clock.
const TICK: Duration = Duration::from_secs(20);
/// A reading of Claude Code's that is younger is good enough (ms), as its hook has it.
const FRESH: f64 = 60_000.0;
/// From here on (percent) a limit is close, and from here on it is as good as reached.
const CLOSE: u8 = 80;
const REACHED: u8 = 95;

/// What the window keeps of that.
#[derive(Default)]
pub(super) struct PlansCard {
    /// A look at the plans once a turn's hook has asked for them ([`super::auto_account`]).
    pub(super) after_turn: Option<Task<()>>,
    /// The accounts, by agent, that were looked at for "Automatic".
    pub(super) looked_for: Vec<(Agent, Vec<String>)>,
    /// Where the ring is.
    ring_at: Rc<Cell<Bounds<Pixels>>>,
    open: Option<Open>,
}

impl PlansCard {
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

/// The card while it is open.
struct Open {
    focus: FocusHandle,
    /// Who had the keys before it.
    before: Option<WeakFocusHandle>,
    scroll: ScrollHandle,
    /// The readings that are still to come.
    reads: usize,
    _tick: Task<()>,
}

/// An account as the card shows it.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    agent: Agent,
    key: String,
    name: String,
    /// "full until 18:00".
    full: Option<String>,
    meters: Vec<Meter>,
    pace: Option<Pace>,
    /// "3 min ago"; `None`: nobody has read it yet.
    read: Option<String>,
    /// That is as new as it gets: reading it again brought nothing.
    asleep: bool,
}

/// The colour of a limit that is `used` so far (percent).
fn colour(used: u8, on: Rgba, plain: Rgba, t: &ChromeTheme) -> Rgba {
    match used {
        REACHED.. => t.danger.readable_on(on),
        CLOSE.. => t.warning.readable_on(on),
        _ => plain,
    }
}

impl Workspace {
    /// Every account that has a plan and somebody signed in, the agents' and theirs in the order of
    /// the lists; `None` while nobody has looked yet.
    fn plan_rows(&self, now: u64, cx: &App) -> Option<Vec<Row>> {
        let known = READABLE.map(|agent| (agent, agents::accounts_known(agent.name(), cx)));
        if known.iter().all(|(_, all)| all.is_empty()) {
            return None;
        }
        let row = |agent: Agent, account: Candidate| {
            let own = account.key == account_key(agent.name(), None);
            let name = self.account_label((!own).then_some(account.key.as_str()));
            let room = agents::room(&account.key, None, cx);
            let full = room.filter(|room| matches!(room, Room::Full(_)));
            let mark = agents::full(&account.key, cx);
            let usage = account.usage.map(|usage| match &mark {
                Some(mark) => since_hit(usage, mark),
                None => usage,
            });
            let usage = usage.as_ref();
            Row {
                agent,
                name,
                full: full.map(|room| room.label(now)),
                meters: usage.map(|usage| meters(usage, now)).unwrap_or_default(),
                pace: usage.and_then(|usage| pace(usage, now)).filter(|_| full.is_none()),
                read: usage.and_then(|usage| age(usage.at as u64, now)),
                asleep: !usage.is_some_and(|usage| plan_reading_fresh(usage.at, now as f64)),
                key: account.key,
            }
        };
        let shown = |account: &Candidate| account.signed_in && !account.billed;
        let rows = known.into_iter().flat_map(|(agent, all)| {
            all.into_iter().filter(shown).map(move |account| (agent, account))
        });
        Some(rows.map(|(agent, account)| row(agent, account)).collect())
    }

    /// The account the ring stands for, and how much is used of the limit that is closest: the
    /// fullest one an open pane's agent works on, else the one new agents get, else any.
    fn ring_of(&self, cx: &App) -> Option<(String, Room, u8)> {
        let used = |key: &String| {
            let room = agents::room(key, None, cx)?;
            let used = match room {
                Room::Full(_) => 100,
                Room::Left(left) => 100 - left,
            };
            Some((key.clone(), room, used))
        };
        let fullest = |keys: Vec<String>| {
            let mut most: Option<(String, Room, u8)> = None;
            for one in keys.iter().filter_map(used) {
                if most.as_ref().is_none_or(|most| one.2 > most.2) {
                    most = Some(one);
                }
            }
            most
        };
        let works = self.panes.iter().filter_map(|(id, p)| {
            let agent = self.agent_of(*id, cx).and_then(|def| Agent::from_name(def.id))?;
            let here = READABLE.contains(&agent) && p.launch.ssh.is_none();
            here.then(|| account_key(agent.name(), self.running_account(p, agent.name())))
        });
        let new = READABLE.map(|agent| {
            account_key(agent.name(), self.launcher.default_account(agent.name()).as_deref())
        });
        let any = || {
            let known = READABLE.map(|agent| agents::accounts_known(agent.name(), cx));
            known.into_iter().flatten().filter(|a| a.signed_in).map(|a| a.key).collect()
        };
        fullest(works.collect()).or_else(|| fullest(new.into())).or_else(|| fullest(any()))
    }

    /// The ring at the sidebar's foot; `None` while nothing is known of any plan.
    pub(super) fn plans_ring(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (key, room, used) = self.ring_of(cx)?;
        let agent = READABLE.into_iter().find(|agent| account_key(agent.name(), None) == key);
        let name = match agent {
            Some(agent) => {
                let of = trunkr_core::agents::find(agent.name()).map_or("", |def| def.name);
                format!("{of}, {}", self.account_label(None))
            }
            None => self.account_label(Some(&key)),
        };
        let tip = format!("Plans\n{name}: {}", room.label(epoch_now_ms()));
        let at = self.plans.ring_at.clone();
        let open = self.plans.open.is_some();
        let shown = colour(used, t.bg_elev, t.text_dim, t);
        let button = div()
            .id("plans-ring")
            .debug_selector(|| "plans-ring".into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(tokens::SIDE_ROW_H))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .when(open, |d| d.bg(hsla(t.hover)))
            .child(ring(f32::from(used) / 100.0, shown, t.border_active.with_alpha(0.65)))
            .child(gpui::canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_plans(window, cx)));
        Some(Tip::new("plans-tip", tip, button).above().flex_none())
    }

    /// "Plans" of Ctrl+K.
    pub(super) fn show_plans(
        &mut self,
        _: &super::ShowPlans,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_plans(window, cx);
    }

    pub(super) fn toggle_plans(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plans.open.is_some() {
            return self.close_plans(window, cx);
        }
        let focus = cx.focus_handle();
        let before = window.focused(cx).map(|focus| focus.downgrade());
        window.focus(&focus, cx);
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let scroll = ScrollHandle::default();
        self.plans.open = Some(Open { focus, before, scroll, reads: 0, _tick: tick });
        self.read_plans_now(cx);
        self.notify_part(Part::Sidebar, cx);
        cx.notify();
    }

    /// The card goes; the keys go back to who had them.
    pub(super) fn close_plans(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.plans.open.take() else { return };
        if open.focus.is_focused(window) {
            let before = open.before.and_then(|focus| focus.upgrade());
            window.focus(&before.unwrap_or_else(|| self.focus.clone()), cx);
        }
        self.notify_part(Part::Sidebar, cx);
        cx.notify();
    }

    /// Reads for the open card what every account has left by now.
    fn read_plans_now(&mut self, cx: &mut Context<Self>) {
        for agent in READABLE {
            let Some(open) = &mut self.plans.open else { return };
            open.reads += 1;
            let read = move |ws: &mut Self, all: Vec<Candidate>, _: &mut _, cx: &mut Context<_>| {
                match agent {
                    Agent::Claude => ws.ask_claude(all, cx),
                    _ => ws.one_read(cx),
                }
            };
            self.read_plans(agent, None, self.main_window, |a, _| a.signed_in, read, cx);
        }
    }

    fn one_read(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.plans.open {
            open.reads = open.reads.saturating_sub(1);
        }
        cx.notify();
    }

    /// Claude Code's accounts whose reading is not from just now are asked for, and read again.
    fn ask_claude(&mut self, all: Vec<Candidate>, cx: &mut Context<Self>) {
        let now = epoch_now_ms() as f64;
        let own = account_key(Agent::Claude.name(), None);
        let old = all.into_iter().filter(|account| {
            let fresh = account.usage.as_ref().is_some_and(|usage| now - usage.at < FRESH);
            account.signed_in && !account.billed && !fresh
        });
        let folders = old.filter_map(|account| {
            let id = Some(account.key.as_str()).filter(|key| *key != own);
            Some(self.launcher.side(Agent::Claude, id)?.folder)
        });
        let folders: Vec<_> = folders.filter(|_| crate::pulse::enabled(cx)).collect();
        if folders.is_empty() {
            return self.one_read(cx);
        }
        // All at once, each on its own thread: it waits for the network.
        let asks: Vec<_> = folders
            .into_iter()
            .map(|folder| {
                cx.background_executor().spawn(async move { agents::ask_claude_here(&folder) })
            })
            .collect();
        cx.spawn(async move |this, cx| {
            for ask in asks {
                ask.await;
            }
            let _ = this.update(cx, |ws, cx| {
                let done = |ws: &mut Self, _, _: &mut _, cx: &mut Context<_>| ws.one_read(cx);
                ws.read_plans(Agent::Claude, None, ws.main_window, |_, _| false, done, cx);
            });
        })
        .detach();
    }

    fn plans_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.plans.open else { return };
        let page = open.scroll.bounds().size.height * 0.8;
        let by = match e.keystroke.key.as_str() {
            "escape" => {
                self.close_plans(window, cx);
                return cx.stop_propagation();
            }
            "down" => px(-40.0),
            "up" => px(40.0),
            "pagedown" => -page,
            "pageup" => page,
            _ => return,
        };
        let at = open.scroll.offset();
        let y = (at.y + by).clamp(-open.scroll.max_offset().y, px(0.0));
        open.scroll.set_offset(point(at.x, y));
        cx.stop_propagation();
        cx.notify();
    }

    /// The card, over the ring, or at the window's corner while the sidebar is not there.
    pub(super) fn render_plans(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.plans.open.as_ref()?;
        let now = epoch_now_ms();
        let rows = self.plan_rows(now, cx);
        let reads = open.reads > 0;
        let quiet = |words: &'static str| {
            div().px(px(PAD)).pb(px(PAD)).text_color(hsla(t.text_dim)).child(words).into_any()
        };
        let list = match rows {
            None if reads => quiet("Reading\u{2026}"),
            Some(rows) if !rows.is_empty() => {
                let rows = rows.into_iter().enumerate();
                let rows = rows.map(|(at, row)| render_row(row, at, reads, now, t, cx));
                let most = window.viewport_size().height - px(FREE);
                let rows = div().flex().flex_col().children(rows);
                let area = ScrollArea::new("plans-list", &open.scroll).chrome(*t).fit().child(rows);
                div().flex().flex_col().max_h(most).child(area).into_any()
            }
            _ => quiet("Nobody is signed in to a plan"),
        };
        let refresh: AnyElement = match reads {
            true => div()
                .flex()
                .size(px(22.0))
                .items_center()
                .justify_center()
                .child(motion::spinner("plans-reads", 12.0, hsla(t.text_dim), cx))
                .into_any_element(),
            false => {
                let again = row_button("plans-refresh", icons::RELOAD, t)
                    .debug_selector(|| "plans-refresh".into())
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.read_plans_now(cx);
                        cx.notify();
                    }));
                Tip::new("plans-refresh-tip", "Read again", again).into_any_element()
            }
        };
        let gear = row_button("plans-settings", icons::GEAR, t)
            .debug_selector(|| "plans-settings".into())
            .on_click(cx.listener(|ws, _, window, cx| {
                ws.close_plans(window, cx);
                ws.open_settings_on(Cat::Agents, window, cx);
            }));
        let gear = Tip::new("plans-settings-tip", "Agent settings", gear);
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.0))
            .pl(px(PAD))
            .pr(px(tokens::SPACE_SM))
            .pt(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_XS))
            .child(
                div()
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Plans"),
            )
            .child(refresh)
            .child(gear);
        let ring = self.plans.ring_at.get();
        let shown = self.sidebar.visible && !ring.is_empty();
        let place = match shown {
            true => point(ring.right() - px(WIDE), ring.top() - px(6.0)),
            false => point(px(0.0), window.viewport_size().height),
        };
        let ring_at = self.plans.ring_at.clone();
        let card = popover(t)
            .id("plans-card")
            .debug_selector(|| "plans-card".into())
            .track_focus(&open.focus)
            .on_key_down(cx.listener(Self::plans_key))
            .on_mouse_down_out(cx.listener(move |ws, e: &MouseDownEvent, window, cx| {
                // The ring's own click closes it.
                if !(shown && ring_at.get().contains(&e.position)) {
                    ws.close_plans(window, cx);
                }
            }))
            .w(px(WIDE).min(window.viewport_size().width - px(16.0)))
            .text_size(px(tokens::UI_FONT_XS))
            .child(head)
            .child(list);
        let card = motion::fade_in(card, "plans-in", cx);
        Some(deferred(Popup::new(Place::Above(place)).child(card)).into_any_element())
    }
}

/// `row`, the `at`th of the card; `reads`: more may still come.
fn render_row(row: Row, at: usize, reads: bool, now: u64, t: &ChromeTheme, cx: &App) -> AnyElement {
    let Row { agent, key, name, full, meters, pace, read, asleep } = row;
    let mark = icons::agent_mark(agent.name(), 14.0, icons::agent_colour(agent.name(), t));
    let danger = hsla(t.danger.readable_on(t.bg_elev));
    let title = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(22.0))
        .text_size(px(tokens::UI_FONT_SM))
        .child(div().flex_none().child(mark))
        .child(
            cut_text(("plan-name", at), name)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(FontWeight::MEDIUM),
        )
        .children(full.map(|full| div().flex_none().text_color(danger).child(full)));
    let nothing = read.is_none();
    let bars: Vec<AnyElement> = meters
        .into_iter()
        .enumerate()
        .map(|(n, meter)| render_meter(meter, (at, n), now, t, cx))
        .collect();
    // In a warning's colour only where it ends before it resets.
    let pace = pace.map(|pace| {
        let ends = matches!(pace, Pace::Ends { .. });
        let colour = if ends { t.warning.readable_on(t.bg_elev) } else { t.text_dim };
        div().flex_1().min_w(px(0.0)).text_color(hsla(colour)).child(pace.line(now))
    });
    let foot = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(20.0))
        .text_color(hsla(t.text_faint))
        .map(|d| match nothing {
            true => d.child(if reads { "Reading\u{2026}" } else { "Nothing read yet" }),
            false => d.map(|d| match pace {
                Some(pace) => {
                    d.child(pace).children(read.map(|read| div().flex_none().child(read)))
                }
                None => d.children(read.map(|read| format!("Read {read}"))),
            }),
        });
    // Its login has run out, or the network is gone: a turn there gets both.
    let foot = match asleep && !reads {
        true => Tip::new(("plan-asleep", at), ASLEEP, foot).into_any_element(),
        false => foot.into_any_element(),
    };
    div()
        .debug_selector(move || format!("plan-{key}"))
        .px(px(PAD))
        .pt(px(6.0))
        .pb(px(tokens::SPACE_SM))
        .when(at > 0, |d| d.border_t_1().border_color(hsla(t.border)))
        .child(title)
        .children(bars)
        .child(foot)
        .into_any_element()
}

/// One limit: a bar of what is used, with the clock as an upright on it.
fn render_meter(
    meter: Meter,
    at: (usize, usize),
    now: u64,
    t: &ChromeTheme,
    cx: &App,
) -> AnyElement {
    let Meter { name, used, clock, resets } = meter;
    let fill = colour(used, t.bg_elev, t.text, t);
    let part = f32::from(used) / 100.0;
    let line = |height: f32| div().absolute().left_0().top(px((14.0 - height) / 2.0)).h(px(height));
    let id = gpui::ElementId::Name(format!("plan-bar-{}-{}", at.0, at.1).into());
    let bar = div()
        .relative()
        .flex_1()
        .h(px(14.0))
        .child(line(2.0).w_full().bg(hsla(t.border_active)))
        .child(line(4.0).rounded(trunkr_ui::rpx(2.0)).bg(hsla(fill)).with_animation(
            id,
            motion::animation(cx, 320, Curve::EASE_OUT),
            move |bar, d| bar.w(relative(part * d)),
        ))
        .children(clock.map(|at| {
            let mark = div().absolute().left(relative(at.min(0.99))).top_0().h_full();
            mark.w(px(2.0)).bg(hsla(t.text_dim))
        }));
    let resets = resets.and_then(|at| time_label(at as f64, now as f64));
    let row = div()
        .flex()
        .items_center()
        .h(px(22.0))
        .child(div().flex_none().w(px(NAME)).text_color(hsla(t.text_dim)).child(name))
        .child(bar)
        .child(div().flex_none().w(px(USED)).text_right().child(format!("{used}%")))
        .child(
            div()
                .flex_none()
                .w(px(RESETS))
                .text_right()
                .text_color(hsla(t.text_faint))
                .children(resets.map(|at| format!("resets {at}"))),
        );
    match clock {
        Some(clock) => {
            let tip = match part <= clock {
                true => "Slower than the clock",
                false => "Faster than the clock",
            };
            let id = gpui::ElementId::Name(format!("plan-tip-{}-{}", at.0, at.1).into());
            Tip::new(id, tip, row).into_any_element()
        }
        None => row.into_any_element(),
    }
}

#[cfg(test)]
mod tests;
