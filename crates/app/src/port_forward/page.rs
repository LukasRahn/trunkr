//! The page of a program on a server, opened from its address in the server's pane: a forward for
//! this page alone, in no list and never switched on by itself, that ends with the page. ssh's
//! questions come up as the main window's dialogs, as for a forward switched on by hand: it is the
//! user's click that starts it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Global};
use trunkr_askpass::Prompter;
use trunkr_core::layout::PaneId;
use trunkr_core::page_forward;
use trunkr_core::port_forward::{self as pf, Ended};
use trunkr_core::ssh::SshRef;

use super::run::{Run, RunState};
use super::{PROBE, PortForwards, RunCell, Status, TICK, id_of, lock, stop_cell};
use crate::config;
use crate::launch::SftpLease;
use crate::ssh_ask;
use crate::ssh_exec::lease_or_no_questions;
use crate::workspace::Message;

const TITLE: &str = "Page on a server";

/// The way to one port of a server.
struct Way {
    server: SshRef,
    /// Host and port there.
    to: (String, u16),
    /// Where it listens here; 0 until that is known.
    port: u16,
    run: RunCell,
    /// Held until ssh got through the login or ended.
    lease: Option<SftpLease>,
    /// The user cancelled one of ssh's questions.
    cancelled: Arc<AtomicBool>,
    up: bool,
    /// The links clicked before it was up: their panes and addresses.
    waiting: Vec<(PaneId, String)>,
    /// The browser panes it was opened for.
    pages: Vec<PaneId>,
}

/// The ways there are now.
#[derive(Default)]
struct Ways(Vec<Way>);

impl Global for Ways {}

/// The page `url`, an address of `server`'s own that a link in pane `from` names, in a browser pane.
pub(crate) fn open(from: PaneId, url: &str, server: SshRef, cx: &mut App) {
    // Every click is in the workspace, whose update is running.
    let url = url.to_owned();
    cx.defer(move |cx| open_now(from, url, server, cx));
}

fn open_now(from: PaneId, url: String, server: SshRef, cx: &mut App) {
    if !cx.has_global::<PortForwards>() {
        return;
    }
    let Some(to) = page_forward::there(&url) else { return };
    if let SshRef::Adhoc(_) = server {
        return failed("Save this server in Settings first".into(), cx);
    }
    // One the user switched on already leads there.
    let saved = super::forwards(cx);
    let same = pf::same_job(&saved, &page_forward::forward(to.clone(), server.clone(), to.1));
    let on = |id: &str| cx.global::<PortForwards>().status(id) == Status::On;
    if let Some(port) = same.filter(|f| id_of(f).is_some_and(on)).and_then(|f| pf::parse(f).ok()) {
        show(from, &url, port.port, cx);
        return;
    }
    let ways = cx.default_global::<Ways>();
    if let Some(way) = ways.0.iter_mut().find(|way| way.server == server && way.to == to) {
        let port = way.port;
        if !way.up {
            if !way.waiting.contains(&(from, url.clone())) {
                way.waiting.push((from, url));
                on_its_way(from, true, cx);
            }
            return;
        }
        if let Some(page) = show(from, &url, port, cx) {
            let ways = cx.global_mut::<Ways>();
            if let Some(way) = ways.0.iter_mut().find(|way| way.server == server && way.to == to) {
                way.pages.push(page);
            }
        }
        return;
    }
    let first = ways.0.is_empty();
    let run = RunCell::default();
    ways.0.push(Way {
        server: server.clone(),
        to: to.clone(),
        port: 0,
        run: run.clone(),
        lease: None,
        cancelled: Arc::default(),
        up: false,
        waiting: vec![(from, url)],
        pages: Vec::new(),
    });
    on_its_way(from, true, cx);
    if first {
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !cx.update(look) {
                    return;
                }
            }
        })
        .detach();
    }
    start(run, server, to, cx);
}

/// Finds a port here and starts the ssh of the way whose cell is `run`.
fn start(run: RunCell, server: SshRef, to: (String, u16), cx: &mut App) {
    let wanted = to.1;
    let port = cx.background_executor().spawn(async move { port_here(wanted) });
    cx.spawn(async move |cx| {
        let port = port.await;
        let made = cx.update(|cx| {
            let way = way_of(&run, cx)?;
            way.port = port;
            let (cancelled, cell) = (way.cancelled.clone(), run.clone());
            let name = format!("localhost:{wanted}");
            let Some(inner) = ssh_ask::main_prompter(name, cx) else {
                over(&run, None, cx);
                return None;
            };
            let prompter: Prompter = Arc::new(move |prompt: &str, hint: &str| {
                let answer = inner(prompt, hint);
                if answer.is_none() && hint != "none" {
                    cancelled.store(true, Ordering::SeqCst);
                    stop_cell(&cell);
                }
                answer
            });
            let f = page_forward::forward(to, server, port);
            let profiles = config::ssh_profiles(cx);
            let main = cx.global::<PortForwards>().main;
            let ssh = main.update(cx, |ws, _, _| ws.forward_start(&f, &profiles, prompter));
            match ssh {
                Ok(Ok(ssh)) => Some(ssh),
                Ok(Err(why)) => {
                    over(&run, Some(why), cx);
                    None
                }
                Err(_) => {
                    over(&run, None, cx);
                    None
                }
            }
        });
        let Some(mut ssh) = made else { return };
        // The lease may wait for the `ssh -V` verdict: off this thread.
        let spawned = cx.background_executor().spawn(async move {
            let lease = lease_or_no_questions(&mut ssh);
            let spawned = Run::start(&ssh.program, &ssh.args, &ssh.env);
            if let (Some(lease), Ok(run)) = (&lease, &spawned) {
                lease.bind(run.pid());
            }
            (lease, spawned)
        });
        let (lease, spawned) = spawned.await;
        cx.update(|cx| match spawned {
            // Without its way it goes again with `spawned`.
            Ok(spawned) => {
                if let Some(way) = way_of(&run, cx) {
                    way.lease = lease;
                    *lock(&run) = Some(Arc::new(spawned));
                }
            }
            Err(e) => over(&run, Some(format!("Could not start ssh: {e}")), cx),
        });
    })
    .detach();
}

fn way_of<'a>(run: &RunCell, cx: &'a mut App) -> Option<&'a mut Way> {
    cx.default_global::<Ways>().0.iter_mut().find(|way| Arc::ptr_eq(&way.run, run))
}

/// Looks at every way: up, ended, or without its page. `false`: there is none left.
fn look(cx: &mut App) -> bool {
    let (mut up, mut gone) = (Vec::new(), Vec::new());
    for way in &mut cx.default_global::<Ways>().0 {
        let Some(run) = lock(&way.run).clone() else { continue };
        let cancelled = way.cancelled.load(Ordering::SeqCst);
        if cancelled {
            run.stop();
        }
        match run.poll() {
            RunState::Starting => {}
            RunState::Connected if !way.up => {
                way.up = true;
                way.lease = None;
                up.push((way.run.clone(), way.port, std::mem::take(&mut way.waiting)));
            }
            RunState::Connected => {}
            RunState::Ended { .. } if cancelled => gone.push((way.run.clone(), None)),
            RunState::Ended { code, stderr, ran_ms } => {
                let ended = Ended { code, stderr, ran_ms, ..Ended::default() };
                gone.push((way.run.clone(), Some(pf::why_ended(&ended))));
            }
        }
    }
    for (run, port, waiting) in up {
        let mut pages = Vec::new();
        for (from, url) in waiting {
            on_its_way(from, false, cx);
            pages.extend(show(from, &url, port, cx));
        }
        if let Some(way) = way_of(&run, cx) {
            way.pages.extend(pages);
        }
    }
    for (run, why) in gone {
        over(&run, why, cx);
    }
    let main = cx.global::<PortForwards>().main;
    let ways = std::mem::take(&mut cx.default_global::<Ways>().0);
    let lives = |way: &Way, cx: &mut App| {
        !way.up || main.read(cx).is_ok_and(|ws| ws.page_lives(&way.pages, way.port, cx))
    };
    let ways: Vec<_> = ways.into_iter().filter(|way| lives(way, cx)).collect();
    let left = !ways.is_empty();
    cx.default_global::<Ways>().0 = ways;
    left
}

/// The page `url` of the server behind `port` here, in a browser pane for the link in pane `from`.
fn show(from: PaneId, url: &str, port: u16, cx: &mut App) -> Option<PaneId> {
    let here = page_forward::here(url, port)?;
    let main = cx.global::<PortForwards>().main;
    main.update(cx, |ws, window, cx| ws.page_of_link(from, &here, window, cx)).ok()?
}

/// The way whose cell is `run` ended for `why`; `None`: the user stopped it.
fn over(run: &RunCell, why: Option<String>, cx: &mut App) {
    let ways = cx.default_global::<Ways>();
    let Some(at) = ways.0.iter().position(|way| Arc::ptr_eq(&way.run, run)) else { return };
    let way = ways.0.remove(at);
    for (from, _) in &way.waiting {
        on_its_way(*from, false, cx);
    }
    if let Some(why) = why {
        failed(pf::stopped_line(&format!("localhost:{}", way.to.1), &why), cx);
    }
}

fn on_its_way(from: PaneId, on: bool, cx: &mut App) {
    let main = cx.global::<PortForwards>().main;
    let _ = main.update(cx, |ws, _, cx| ws.page_on_its_way(from, on, cx));
}

fn failed(why: String, cx: &mut App) {
    let main = cx.global::<PortForwards>().main;
    let _ = main.update(cx, |ws, _, cx| ws.say(Message::failed(TITLE, why), cx));
}

/// A port of this computer that nothing answers on: `wanted`, so that the page has the address it
/// has there, else another. Connects, so off the UI thread.
fn port_here(wanted: u16) -> u16 {
    let both: [IpAddr; 2] = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    // A program that listens on every address does not keep another from one of them.
    let answers = |port| {
        both.iter().any(|ip| TcpStream::connect_timeout(&SocketAddr::new(*ip, port), PROBE).is_ok())
    };
    if TcpListener::bind((Ipv4Addr::LOCALHOST, wanted)).is_ok() && !answers(wanted) {
        return wanted;
    }
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|taken| taken.local_addr());
    free.map_or(wanted, |at| at.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_something_answers_on_is_left_alone() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let other = port_here(port);
        assert!(other != port && other != 0);
        drop(taken);
        assert_eq!(port_here(port), port);
    }
}
