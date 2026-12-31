//! The dev servers of the terminals: a quiet `localhost:5173` in the header of the pane one runs
//! in, gone when it stops, and a line under a pane whose own server found the port taken, which
//! says who has it. What a terminal prints only says that a look is worth it; the system says what
//! listens and in whose shell ([`trunkr_askpass::ports`]). It is looked at in the background: a few
//! times after a server was named, then now and then while one shows, else never.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, MouseButton, SharedString, Task, Window, div,
    prelude::*, px,
};
use trunkr_askpass::ports::{Seen, Server};
use trunkr_core::browser_pane::{dev_url, printed_ports};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::PaneId;
use trunkr_core::link_ways::{self, Goes, LinksOpen};
use trunkr_core::servers::{self, Listens, Room, Terminal, shown};
use trunkr_ui::{Button, ButtonVariant, MenuItem, Size, Tip, cut_text, hsla};

use super::Workspace;
use super::failover::bar;
use super::parts::Part;
use crate::config::setting_value;
use crate::pane::WebWay;

/// The looks after a server was named: it says where it listens a moment before it does, and that a
/// port is taken a moment before it ends.
const SOON: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];
/// The looks while one shows, for a server that ends without its terminal's word (an agent's), and
/// while another app is in front.
const EVERY: Duration = Duration::from_secs(10);
const EVERY_UNSEEN: Duration = Duration::from_secs(60);
/// How long after a program came or went.
const NOW: Duration = Duration::from_millis(250);
/// How long output that names what was not there is worth no further look.
const AGAIN: Duration = Duration::from_secs(10);
/// The lines of a terminal that are read for an address.
const NAMED_IN: usize = 300;
/// How long a server gets to end before the line says that it still runs.
const ENDS_IN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Servers {
    /// The ports each pane's header shows.
    shown: BTreeMap<PaneId, Vec<u16>>,
    /// The ports each terminal ever named.
    named: HashMap<PaneId, Vec<u16>>,
    /// The panes whose output named a server, or a port that is taken, since the last looks.
    asks: HashSet<PaneId>,
    /// How many of [`SOON`] are done.
    looks: usize,
    /// The panes whose last looks found nothing, and when.
    nothing: HashMap<PaneId, Instant>,
    look: Option<Task<()>>,
    /// The panes whose server found its port taken.
    taken: HashMap<PaneId, Taken>,
}

/// Who has the port a pane's server wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Taken {
    port: u16,
    by: Holder,
    /// It is being ended.
    ends: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Holder {
    /// A program of this pane.
    Pane(PaneId),
    /// One that no pane started, by its name where the system tells it.
    Other(Option<String>),
}

impl Servers {
    /// How long until the next look; `None`: nothing is left to look for.
    fn wait(&mut self, seen: bool, now: Instant) -> Option<Duration> {
        if let Some(soon) = SOON.get(self.looks) {
            self.looks += 1;
            return Some(*soon);
        }
        if self.shown.is_empty() && self.taken.is_empty() {
            return None;
        }
        // The slow looks are for what shows. Of the others the next word is news again.
        self.nothing.extend(self.asks.drain().map(|pane| (pane, now)));
        Some(if seen { EVERY } else { EVERY_UNSEEN })
    }

    /// The looks are over: what was named is not there, which more of the same output says again.
    fn found_nothing(&mut self, now: Instant) {
        self.nothing.retain(|_, at| now.duration_since(*at) < AGAIN);
        self.nothing.extend(self.asks.drain().map(|pane| (pane, now)));
        // It ends by itself: this is called by it.
        if let Some(look) = self.look.take() {
            look.detach();
        }
    }

    fn forget(&mut self, gone: impl Fn(PaneId) -> bool) {
        self.shown.retain(|pane, _| !gone(*pane));
        self.named.retain(|pane, _| !gone(*pane));
        self.taken.retain(|pane, _| !gone(*pane));
        self.asks.retain(|pane| !gone(*pane));
    }
}

impl Workspace {
    /// The output of pane `id` named a server of this computer, or a port that is taken. One in an
    /// SSH pane is its server's.
    pub(super) fn server_named(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if self.panes.get(&id).is_none_or(|pane| pane.launch.ssh.is_some()) {
            return;
        }
        // A server that names itself with every request it serves asks for no further look.
        let news = self.servers.asks.insert(id) && !self.servers.shown.contains_key(&id);
        if !news {
            return;
        }
        let now = cx.background_executor().now();
        let nothing = self.servers.nothing.get(&id);
        let nothing = nothing.is_some_and(|at| now.duration_since(*at) < AGAIN);
        // Looks that are under way anyway begin anew after the next one; one that is due only now and
        // then, for another server that shows, would come late.
        let soon = self.servers.look.is_some() && self.servers.looks < SOON.len();
        self.servers.looks = if nothing { SOON.len() - 1 } else { 0 };
        if !soon {
            self.look_at_servers(nothing.then_some(AGAIN), cx);
        }
    }

    /// Another program runs in pane `id`, or none any more: what is said of its server may be over.
    pub(super) fn server_may_end(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let servers = &self.servers;
        let holds = |taken: &Taken| taken.by == Holder::Pane(id);
        if servers.shown.contains_key(&id)
            || servers.asks.contains(&id)
            || servers.taken.values().any(holds)
        {
            self.look_at_servers(Some(NOW), cx);
        }
    }

    /// The window is in front again: what it says of the servers is from a while ago.
    pub(super) fn servers_seen_again(&mut self, cx: &mut Context<Self>) {
        if !self.servers.shown.is_empty() || !self.servers.taken.is_empty() {
            self.look_at_servers(Some(NOW), cx);
        }
    }

    /// The user typed in pane `id`: they go on from there by themselves.
    pub(super) fn typed_at_taken(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if self.servers.taken.remove(&id).is_some() {
            self.redraw_card(id, cx);
        }
    }

    /// Looks who listens, `first` from now or when the next look is due, until nothing is left to
    /// look for. It takes the place of the looks under way.
    fn look_at_servers(&mut self, first: Option<Duration>, cx: &mut Context<Self>) {
        let mut first = first;
        self.servers.look = Some(cx.spawn(async move |ws, cx| {
            loop {
                let wait = ws.update(cx, |ws, cx| {
                    let seen = cx.active_window().is_some();
                    let now = cx.background_executor().now();
                    let wait = first.take().or_else(|| ws.servers.wait(seen, now));
                    if wait.is_none() {
                        ws.servers.found_nothing(now);
                    }
                    wait
                });
                let Ok(Some(wait)) = wait else { return };
                cx.background_executor().timer(wait).await;
                let Ok((ports, shells)) = ws.update(cx, |ws, cx| ws.servers_asked(cx)) else {
                    return;
                };
                let stub = ws.update(cx, |_, cx| pretended(cx)).ok().flatten();
                let seen =
                    cx.background_spawn(async move { stub.unwrap_or_else(|| look(ports, shells)) });
                let (seen, names) = seen.await;
                if ws.update(cx, |ws, cx| ws.servers_seen(&seen, &names, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// The ports to look at and the shells they may belong to.
    fn servers_asked(&mut self, cx: &App) -> (Vec<u16>, Vec<u32>) {
        let panes = &self.panes;
        self.servers.forget(|pane| !panes.contains_key(&pane));
        for id in &self.servers.asks {
            let Some(pane) = self.panes.get(id) else { continue };
            let text = pane.view.read(cx).tail_text(NAMED_IN);
            let named = self.servers.named.entry(*id).or_default();
            let found = printed_ports([text.as_str()]);
            named
                .extend(found.into_iter().filter(|port| !named.contains(port)).collect::<Vec<_>>());
        }
        let mut ports: Vec<u16> = self.servers.named.values().flatten().copied().collect();
        ports.extend(self.servers.asks.iter().filter_map(|id| self.port_taken(*id, cx)));
        ports.extend(self.servers.taken.values().map(|taken| taken.port));
        ports.sort_unstable();
        ports.dedup();
        let here = self.panes.values().filter(|pane| pane.launch.ssh.is_none());
        (ports, here.filter_map(|pane| pane.view.read(cx).pid()).collect())
    }

    /// The port that the end of pane `id`'s text says is taken; none in an agent's, which reads that
    /// itself.
    fn port_taken(&self, id: PaneId, cx: &App) -> Option<u16> {
        if self.runs_agent(id, cx) {
            return None;
        }
        servers::taken(&self.panes.get(&id)?.view.read(cx).tail_text(NAMED_IN))
    }

    /// Takes over what a look saw; `names`: what the programs outside are called.
    fn servers_seen(&mut self, seen: &Seen, names: &HashMap<u16, String>, cx: &mut Context<Self>) {
        let shell_of = |ws: &Self, id: &PaneId| ws.panes.get(id)?.view.read(cx).pid();
        let terminals: Vec<Terminal> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.launch.ssh.is_none())
            .map(|(&pane, state)| {
                let shell = state.view.read(cx).pid();
                let busy = shell.is_some_and(|shell| seen.busy.contains(&shell));
                let ports = self.servers.named.get(&pane).cloned().unwrap_or_default();
                Terminal { pane, shell, runs: busy && !self.runs_agent(pane, cx), ports }
            })
            .collect();
        let up: Vec<Listens> =
            seen.servers.iter().map(|s| Listens { port: s.port, shell: s.shell }).collect();
        let now = shown(&terminals, &up);
        let before = std::mem::replace(&mut self.servers.shown, now);
        let now = &self.servers.shown;
        let news = before.keys().chain(now.keys()).filter(|p| before.get(p) != now.get(p));
        let mut news: HashSet<PaneId> = news.copied().collect();

        // Who has a port that a server wanted, once that server is over.
        let holder = |port: u16| -> Option<Holder> {
            let server = seen.servers.iter().find(|server| server.port == port)?;
            let pane = server.shell.and_then(|shell| {
                terminals.iter().find(|t| t.shell == Some(shell)).map(|t| t.pane)
            });
            Some(pane.map_or_else(|| Holder::Other(names.get(&port).cloned()), Holder::Pane))
        };
        let mut taken = HashMap::new();
        for (&pane, was) in &self.servers.taken {
            // One that is being ended goes by `free_port`, which has the command run again then.
            let by = holder(was.port).or_else(|| was.ends.then(|| was.by.clone()));
            if let Some(by) = by {
                taken.insert(pane, Taken { by, ..was.clone() });
            }
        }
        let over =
            |id: &PaneId| shell_of(self, id).is_some_and(|shell| !seen.busy.contains(&shell));
        let over: Vec<PaneId> = self.servers.asks.iter().copied().filter(over).collect();
        for pane in over {
            self.servers.asks.remove(&pane);
            let Some(port) = self.port_taken(pane, cx) else { continue };
            let by = holder(port).filter(|by| *by != Holder::Pane(pane));
            if let Some(by) = by {
                taken.entry(pane).or_insert(Taken { port, by, ends: false });
            }
        }
        // Those that show it are looked at again anyway.
        let Servers { asks, shown, .. } = &mut self.servers;
        asks.retain(|pane| !shown.contains_key(pane));
        let before = std::mem::replace(&mut self.servers.taken, taken);
        let now = &self.servers.taken;
        news.extend(before.keys().chain(now.keys()).filter(|p| before.get(p) != now.get(p)));
        for pane in news {
            self.redraw_card(pane, cx);
        }
    }

    /// What pane `id` has room for of its servers; a window of its own has room for all.
    pub(super) fn server_room(&self, id: PaneId) -> Room {
        let own = self.detached.panes.contains_key(&id);
        let spot = self.drags.pane_bounds.get(&id).filter(|_| !own);
        spot.map_or(Room::Whole, |spot| Room::of(f32::from(spot.bounds.get().size.width)))
    }

    /// Whether pane `id`'s header shows a server.
    pub(super) fn has_server(&self, id: PaneId) -> bool {
        self.servers.shown.contains_key(&id)
    }

    fn redraw_card(&self, id: PaneId, cx: &mut Context<Self>) {
        self.notify_part(Part::Card(id), cx);
        if self.detached.panes.contains_key(&id) {
            cx.notify();
        }
    }

    /// What pane `id`'s header says of its servers in `room`: the first one's address, which opens
    /// it, and how many more, which are in a menu.
    pub(super) fn server_chips(
        &self,
        id: PaneId,
        room: Room,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ports = self.servers.shown.get(&id)?;
        let (&first, more) = ports.split_first()?;
        let look = |name: &'static str, text: SharedString| {
            div()
                .id((name, id))
                .debug_selector(move || format!("{name}-{id}"))
                .flex_none()
                .px(px(5.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .text_size(px(tokens::UI_FONT_XS))
                .font_weight(FontWeight::NORMAL)
                .text_color(hsla(t.text_dim))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
                // Not a grip of the header or of the window.
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(text)
        };
        let open = look("server", room.label(first)?.into()).on_click(cx.listener(
            move |ws, event: &ClickEvent, window, cx| ws.open_server(id, first, event, window, cx),
        ));
        let tip = format!("Open http://localhost:{first}");
        let rest = (!more.is_empty()).then(|| {
            let ports = more.to_vec();
            let menu = look("servers-more", format!("+{}", more.len()).into())
                .relative()
                .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left))
                .on_click(cx.listener(move |_, event: &ClickEvent, window, cx| {
                    let ws = cx.weak_entity();
                    let row = |port: u16| {
                        let ws = ws.clone();
                        MenuItem::item(format!("localhost:{port}"), move |window, cx| {
                            let _ = ws.update(cx, |ws, cx| {
                                ws.open_web_way(id, &dev_url(port), WebWay::Here, window, cx);
                            });
                        })
                    };
                    let rows = ports.iter().copied().map(row).collect();
                    let family = trunkr_ui::MenuFamily::Floating;
                    trunkr_ui::open_dropdown(window, cx, family, event.position(), rows);
                }));
            Tip::new(("servers-more-tip", id), "More servers of this pane", menu).flex_none()
        });
        let chips = div()
            .flex()
            .flex_none()
            .items_center()
            .pl(px(6.0))
            .child(Tip::new(("server-tip", id), tip, open).flex_none())
            .children(rest);
        Some(chips.into_any_element())
    }

    /// Opens the server on `port` as a click on its address in the terminal would.
    fn open_server(
        &mut self,
        id: PaneId,
        port: u16,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (url, held) = (dev_url(port), event.modifiers());
        let other = if cfg!(target_os = "macos") { held.platform } else { held.control };
        let rule = LinksOpen::of(setting_value(cx, link_ways::KEY));
        let way = match link_ways::goes(rule, &url, false, other) {
            Goes::Browser => WebWay::System,
            Goes::Trunkr | Goes::Ask => WebWay::Here,
        };
        self.open_web_way(id, &url, way, window, cx);
    }

    /// What the line under pane `id` says of the port its server wanted: `None` where it has none.
    fn taken_line(&self, id: PaneId, cx: &App) -> Option<(String, String)> {
        let Taken { port, by, ends } = self.servers.taken.get(&id)?;
        let (name, tip) = match by {
            Holder::Pane(pane) => {
                let command = self.panes.get(pane)?.view.read(cx).command();
                let name = command.unwrap_or_else(|| self.pane_label(*pane, cx)).to_string();
                let (place, own) = (self.place_label(*pane, cx), self.place_label(id, cx));
                let name = if place == own { name } else { format!("{name} \u{b7} {place}") };
                (name.clone(), name)
            }
            Holder::Other(Some(name)) => (name.clone(), format!("{name}, not from a pane here")),
            Holder::Other(None) => {
                ("another program".to_owned(), "Not from a pane here".to_owned())
            }
        };
        Some(match ends {
            true => (format!("Ending {name}\u{2026}"), tip),
            false => (format!("Port {port} is held by {name}"), tip),
        })
    }

    /// The line under pane `id` whose server found its port taken: who has it, the way there, and
    /// ending that one. What an agent runs ends only in its own pane. In a narrow pane the ways stand
    /// under the words.
    pub(super) fn taken_bar(
        &self,
        id: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (line, tip) = self.taken_line(id, cx)?;
        let taken = self.servers.taken.get(&id)?;
        let held_by = match taken.by {
            Holder::Pane(pane) if !taken.ends => Some(pane),
            _ => None,
        };
        let there = held_by.map(|pane| {
            let ws = cx.weak_entity();
            let go = Button::new(("taken-there", id), "Go there")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.activate(pane, window, cx));
                });
            div().flex_none().debug_selector(move || format!("taken-there-{id}")).child(go)
        });
        let end = held_by.filter(|pane| !self.runs_agent(*pane, cx)).map(|pane| {
            let ws = cx.weak_entity();
            let end = Button::new(("taken-end", id), "End and retry").size(Size::Compact).on_press(
                move |_, _, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.free_port(id, pane, cx));
                },
            );
            div().flex_none().debug_selector(move || format!("taken-end-{id}")).child(end)
        });
        let line = cut_text(("taken-line", id), line).flex_1();
        let line = Tip::new(("taken-tip", id), tip, line);
        let ways = held_by
            .is_some()
            .then(|| div().flex().flex_none().gap(px(4.0)).ml_auto().children(there).children(end));
        let bar = bar(t)
            .debug_selector(move || format!("taken-{id}"))
            .h_auto()
            .min_h(px(40.0))
            .flex_wrap()
            .py(px(4.0))
            // What the words need of a line: with less left beside them, the ways go under them.
            .child(line.flex_1().flex_basis(px(200.0)).min_w(px(0.0)).py(px(4.0)))
            .children(ways);
        Some(bar.into_any_element())
    }

    /// Presses Ctrl+C in pane `by`, whose server has the port that pane `id` wants, and once that is
    /// free has the shell of `id` bring its last command back. It is run only where it is the one
    /// that stands above: a shell can remember what another window ran.
    fn free_port(&mut self, id: PaneId, by: PaneId, cx: &mut Context<Self>) {
        let Some(holder) = self.panes.get(&by) else { return };
        let Some(taken) = self.servers.taken.get_mut(&id) else { return };
        taken.ends = true;
        let port = taken.port;
        holder.view.read(cx).interrupt();
        self.redraw_card(id, cx);
        cx.spawn(async move |ws, cx| {
            let steps = 20;
            for _ in 0..steps {
                cx.background_executor().timer(ENDS_IN / steps).await;
                let stub = ws.update(cx, |_, cx| pretended(cx)).ok().flatten();
                let seen =
                    cx.background_spawn(
                        async move { stub.unwrap_or_else(|| look(vec![port], vec![])) },
                    );
                if seen.await.0.servers.iter().any(|server| server.port == port) {
                    continue;
                }
                let recalled = ws.update(cx, |ws, cx| {
                    // Gone, or the user went on by themselves meanwhile.
                    ws.servers.taken.remove(&id)?;
                    ws.redraw_card(id, cx);
                    let view = ws.panes.get(&id)?.view.clone();
                    let before = view.read(cx).tail_text(NAMED_IN);
                    view.read(cx).recall();
                    Some((view, before))
                });
                let Ok(Some((view, before))) = recalled else { return };
                cx.background_executor().timer(NOW).await;
                let _ = ws.update(cx, |ws, cx| {
                    let line = view.read(cx).tail_text(1);
                    match servers::stands_above(&line, &before) {
                        true => view.read(cx).type_text("\r"),
                        false => ws.hint(id, "Enter runs it again", false, cx),
                    }
                });
                return;
            }
            let _ = ws.update(cx, |ws, cx| {
                let Some(taken) = ws.servers.taken.get_mut(&id) else { return };
                taken.ends = false;
                ws.redraw_card(id, cx);
                ws.hint(id, "It still runs", true, cx);
            });
        })
        .detach();
    }
}

/// A look at who listens, off the UI thread, and what those outside our shells are called. Where the
/// system does not tell who, only that something answers.
fn look(ports: Vec<u16>, shells: Vec<u32>) -> (Seen, HashMap<u16, String>) {
    let seen = trunkr_askpass::ports::look(&ports, &shells).unwrap_or_else(|| Seen {
        servers: crate::browser_pane::listening_ports(ports)
            .into_iter()
            .map(|port| Server { port, pid: None, shell: None })
            .collect(),
        busy: Vec::new(),
    });
    let outside = seen.servers.iter().filter(|server| server.shell.is_none());
    let name = |server: &Server| Some((server.port, trunkr_askpass::peer::program(server.pid?)?));
    let names = outside.filter_map(name).collect();
    (seen, names)
}

/// What a test says that a look saw.
#[cfg(test)]
#[derive(Clone, Default)]
struct Pretended(Seen, HashMap<u16, String>);

#[cfg(test)]
impl gpui::Global for Pretended {}

#[cfg(test)]
fn pretended(cx: &App) -> Option<(Seen, HashMap<u16, String>)> {
    let Pretended(seen, names) = cx.try_global::<Pretended>().cloned().unwrap_or_default();
    Some((seen, names))
}

#[cfg(not(test))]
fn pretended(_: &App) -> Option<(Seen, HashMap<u16, String>)> {
    None
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;

    /// Two terminals side by side, whose shells are the processes 10 and 20.
    fn two(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        cx.simulate_resize(gpui::size(px(1400.0), px(900.0)));
        cx.update(|_, cx| {
            for id in 1..=2 {
                let pane = view.read(cx).panes[&id].view.clone();
                pane.update(cx, |pane, _| pane.pretend_pid(id as u32 * 10));
            }
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// The system says from now on that `servers` listen, a port and its shell each, and which
    /// shells are busy.
    fn listens(servers: &[(u16, Option<u32>)], busy: &[u32], cx: &mut VisualTestContext) {
        let server = |&(port, shell)| Server { port, pid: Some(7), shell };
        let seen = Seen { servers: servers.iter().map(server).collect(), busy: busy.to_vec() };
        let names = servers.iter().filter(|(_, shell)| shell.is_none());
        let names = names.map(|(port, _)| (*port, "node".to_owned())).collect();
        cx.update(|_, cx| cx.set_global(Pretended(seen, names)));
    }

    fn prints(view: &Entity<Workspace>, id: PaneId, text: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.read(cx).feed_output(text.as_bytes());
            view.update(cx, |ws, cx| ws.server_named(id, cx));
        });
    }

    fn after(time: Duration, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    fn sent(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| view.read(cx).panes[&id].view.read(cx).take_sent())
    }

    /// WHEN a dev server printed its address THEN the header of its pane says so, whichever pane
    /// named it, and no more once it stopped; then nothing looks any more.
    #[gpui::test]
    fn a_server_shows_in_its_pane_until_it_stops(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20)), (9229, Some(20))], &[20], cx);
        prints(&view, 1, "I started it: http://localhost:5173/\r\n", cx);
        assert!(cx.debug_bounds("server-2").is_none(), "nothing was looked at yet");
        after(SOON[0], cx);
        assert!(cx.debug_bounds("server-2").is_some());
        assert!(cx.debug_bounds("server-1").is_none(), "it only talks of it");
        assert!(cx.debug_bounds("servers-more-2").is_none(), "nobody named the other port");

        listens(&[], &[], cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.server_may_end(2, cx)));
        after(NOW, cx);
        assert!(cx.debug_bounds("server-2").is_none(), "it stopped");
        for soon in SOON {
            after(soon, cx);
        }
        cx.update(|_, cx| assert!(view.read(cx).servers.look.is_none(), "it looks for ever"));
    }

    /// WHEN one server shows already THEN the next one is looked for as soon as the first was.
    #[gpui::test]
    fn a_second_server_shows_as_soon_as_the_first(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 2, "http://localhost:5173/\r\n", cx);
        for soon in SOON {
            after(soon, cx);
        }
        assert!(cx.debug_bounds("server-2").is_some());
        listens(&[(5173, Some(20)), (5174, Some(10))], &[10, 20], cx);
        prints(&view, 1, "http://localhost:5174/\r\n", cx);
        after(SOON[0], cx);
        assert!(cx.debug_bounds("server-1").is_some(), "it comes late");
    }

    /// WHEN a server names itself again and again THEN that asks for no look beyond the next one.
    #[gpui::test]
    fn a_talkative_server_asks_for_no_more_looks(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[], &[20], cx);
        prints(&view, 2, "GET http://localhost:5173/\r\n", cx);
        for soon in SOON {
            after(soon, cx);
        }
        prints(&view, 2, "GET http://localhost:5173/\r\n", cx);
        listens(&[(5173, Some(20))], &[20], cx);
        after(SOON[0], cx);
        assert!(cx.debug_bounds("server-2").is_none(), "it looked again at once");
        after(AGAIN, cx);
        assert!(cx.debug_bounds("server-2").is_some());
    }

    const FAILED: &str = "PS C:\\web> npm run dev\r\nError: listen EADDRINUSE: address already in use \
                          :::5173\r\nPS C:\\web> ";

    /// WHEN a pane's server ends as its port is taken THEN a line there says who has it, and "End and
    /// retry" presses Ctrl+C there and runs the same command again once the port is free.
    #[gpui::test]
    fn a_taken_port_is_freed_on_a_click(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.runs_for_test(Some("npm run dev"), cx));
        });
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 1, FAILED, cx);
        after(SOON[0], cx);
        let line = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).taken_line(1, cx).map(|(line, _)| line))
        };
        assert_eq!(line(cx).as_deref(), Some("Port 5173 is held by npm run dev"));
        let end = cx.debug_bounds("taken-end-1").expect("no button");
        cx.simulate_click(end.center(), gpui::Modifiers::default());
        assert_eq!(sent(&view, 2, cx), "\x03");
        assert_eq!(line(cx).as_deref(), Some("Ending npm run dev\u{2026}"));
        let step = ENDS_IN / 20;
        after(step, cx);
        assert_eq!(sent(&view, 1, cx), "", "the port is held still");
        listens(&[], &[], cx);
        after(step, cx);
        assert_eq!(sent(&view, 1, cx), "\x1b[A");
        assert_eq!(line(cx), None);
        cx.update(|_, cx| {
            view.read(cx).panes[&1].view.read(cx).feed_output(b"npm run dev");
        });
        after(NOW, cx);
        assert_eq!(sent(&view, 1, cx), "\r");
    }

    /// WHEN another look sees the port free before the ending does THEN the command is run again all
    /// the same.
    #[gpui::test]
    fn a_look_meanwhile_does_not_stop_the_retry(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 1, FAILED, cx);
        after(SOON[0], cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.free_port(1, 2, cx)));
        listens(&[], &[], cx);
        let none = Seen { servers: Vec::new(), busy: Vec::new() };
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.servers_seen(&none, &HashMap::new(), cx)));
        after(ENDS_IN / 20, cx);
        assert_eq!(sent(&view, 1, cx), "\x1b[A", "it was not run again");
    }

    /// WHEN a pane that named what is not there names a server later THEN that one shows as soon as
    /// any, though another pane's shows all the while.
    #[gpui::test]
    fn what_was_not_there_does_not_hold_up_the_next(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 2, "http://localhost:5173/\r\n", cx);
        prints(&view, 1, "see http://localhost:9999/\r\n", cx);
        for wait in SOON {
            after(wait, cx);
        }
        after(AGAIN, cx);
        listens(&[(5173, Some(20)), (4000, Some(10))], &[10, 20], cx);
        prints(&view, 1, "http://localhost:4000/\r\n", cx);
        after(SOON[0], cx);
        assert!(cx.update(|_, cx| view.read(cx).has_server(1)), "it waits for the slow looks");
    }

    /// WHEN the pane is too narrow for the words and the ways side by side THEN the ways stand under
    /// them, all of both in the pane.
    #[gpui::test]
    fn a_narrow_pane_has_the_ways_under_the_words(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 1, FAILED, cx);
        after(SOON[0], cx);
        let parts = |cx: &mut VisualTestContext| {
            let [bar, there, end] = ["taken-1", "taken-there-1", "taken-end-1"]
                .map(|part| cx.debug_bounds(part).expect("it is not there"));
            assert!(there.left() > bar.left() && end.left() > there.right(), "{there:?} {end:?}");
            assert!(end.right() < bar.right() && end.bottom() < bar.bottom(), "{bar:?} {end:?}");
            (bar, end)
        };
        let (wide, _) = parts(cx);
        assert_eq!(wide.size.height, px(40.0));
        cx.simulate_resize(gpui::size(px(500.0), px(700.0)));
        after(Duration::from_secs(1), cx);
        let (narrow, end) = parts(cx);
        assert!(narrow.size.width < px(300.0), "{narrow:?}");
        assert!(end.top() > narrow.center().y - px(4.0), "{narrow:?} {end:?}");
    }

    /// WHEN the shell brings back another command than the one above THEN it is not run.
    #[gpui::test]
    fn another_windows_command_is_not_run(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, Some(20))], &[20], cx);
        prints(&view, 1, FAILED, cx);
        after(SOON[0], cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.free_port(1, 2, cx)));
        listens(&[], &[], cx);
        after(ENDS_IN / 20, cx);
        cx.update(|_, cx| {
            view.read(cx).panes[&1].view.read(cx).feed_output(b"git push --force");
        });
        after(NOW, cx);
        assert_eq!(sent(&view, 1, cx), "\x1b[A", "it ran");
    }

    /// WHEN no pane has the port THEN the line names the program and offers no end of it, and goes
    /// once the user types there.
    #[gpui::test]
    fn a_program_from_outside_is_only_named(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        listens(&[(5173, None)], &[], cx);
        prints(&view, 1, FAILED, cx);
        after(SOON[0], cx);
        cx.update(|_, cx| {
            let line = view.read(cx).taken_line(1, cx).map(|(line, _)| line);
            assert_eq!(line.as_deref(), Some("Port 5173 is held by node"));
        });
        assert!(cx.debug_bounds("taken-1").is_some());
        assert!(
            cx.debug_bounds("taken-end-1").is_none() && cx.debug_bounds("taken-there-1").is_none()
        );
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.typed_at_taken(1, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("taken-1").is_none());
    }
}
