//! The page of a program on a server, opened from its address in the server's pane: a forward for
//! this page alone, in no list and never switched on by itself, that ends with the page. ssh's
//! questions come up as the main window's dialogs, as for a forward switched on by hand: it is the
//! user's click that starts it.
//!
//! What leads where is known here too, a forward of the user's own list included: a browser pane asks
//! whose program answers at an address of this computer ([`behind`]).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Global};
use trunkr_askpass::Prompter;
use trunkr_core::layout::PaneId;
use trunkr_core::page_forward::{self, OnServer, leads_to, port_of};
use trunkr_core::port_forward::{self as pf, Ended, Kind};
use trunkr_core::sftp::visible_name;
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
    way_to(from, url, server, to, cx);
}

/// The way to the program `on` again, for browser pane `pane`, whose page is at `url`.
pub(crate) fn connect(pane: PaneId, url: &str, on: OnServer, cx: &mut App) {
    let url = url.to_owned();
    cx.defer(move |cx| {
        if cx.has_global::<PortForwards>() {
            way_to(pane, url, on.ssh, on.to, cx);
        }
    });
}

fn way_to(from: PaneId, url: String, server: SshRef, to: (String, u16), cx: &mut App) {
    // One the user switched on already leads there.
    if let Some(port) = saved_to(&server, &to, cx) {
        show(from, &url, port, cx);
        return;
    }
    if let SshRef::Adhoc(_) = server {
        return failed("Save this server in Settings first".into(), cx);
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

/// The forwards of the user's list that are on and lead to a port of a server's.
fn saved_on(cx: &App) -> Vec<OnServer> {
    let Some(forwards) = cx.try_global::<PortForwards>() else { return Vec::new() };
    let on = |f: &serde_json::Value| id_of(f).is_some_and(|id| forwards.status(id) == Status::On);
    let all = super::forwards(cx).into_iter().filter(on);
    let parsed = all.filter_map(|f| pf::parse(&f).ok()).filter(|f| f.kind == Kind::Local);
    let to = |f: pf::PortForward| {
        Some(OnServer { ssh: f.ssh, to: (f.host?, f.host_port?), here: f.port })
    };
    parsed.filter_map(to).collect()
}

/// Where the one of them that leads `to` there on `server` listens.
fn saved_to(server: &SshRef, to: &(String, u16), cx: &App) -> Option<u16> {
    let mut on = saved_on(cx).into_iter();
    on.find(|on| on.ssh == *server && leads_to(&on.to, to)).map(|on| on.here)
}

/// Every way that is up, the user's own forwards first.
fn ways_up(cx: &App) -> Vec<OnServer> {
    let ways = cx.try_global::<Ways>().into_iter().flat_map(|ways| &ways.0).filter(|way| way.up);
    let made =
        ways.map(|way| OnServer { ssh: way.server.clone(), to: way.to.clone(), here: way.port });
    saved_on(cx).into_iter().chain(made).collect()
}

/// The program of a server that answers at `url`, an address of this computer, through a forward.
pub(crate) fn behind(url: &str, cx: &App) -> Option<OnServer> {
    let port = port_of(url)?;
    ways_up(cx).into_iter().find(|on| on.here == port)
}

/// Where a way to the same program listens now: where it did before, if it still does.
pub(crate) fn port_to(on: &OnServer, cx: &App) -> Option<u16> {
    let ports = ways_up(cx).into_iter().filter(|way| way.is(on)).map(|way| way.here);
    ports.min_by_key(|port| *port != on.here)
}

/// The ports here that lead to `server`.
pub(crate) fn ports_to(server: &SshRef, cx: &App) -> Vec<u16> {
    ways_up(cx).into_iter().filter(|way| way.ssh == *server).map(|way| way.here).collect()
}

/// Whether the way to `on` is being made.
pub(crate) fn is_on_its_way(on: &OnServer, cx: &App) -> bool {
    let ways = cx.try_global::<Ways>();
    let made = |way: &Way| !way.up && way.server == on.ssh && leads_to(&way.to, &on.to);
    ways.is_some_and(|ways| ways.0.iter().any(made))
}

/// Whether the way to `on` is one of the user's list, which does not go with the page.
pub(crate) fn is_saved(on: &OnServer, cx: &App) -> bool {
    saved_to(&on.ssh, &on.to, cx).is_some()
}

/// What `server` is called.
pub(crate) fn name(server: &SshRef, cx: &App) -> String {
    match server {
        SshRef::Profile { id } => crate::servers::name(id, cx).unwrap_or("a server".into()),
        SshRef::ConfigHost { host } => visible_name(host),
        SshRef::Adhoc(to) => visible_name(&to.text()),
    }
}

/// Something leads to `on` from now on, in place of all there was.
#[cfg(test)]
pub(crate) fn up_for_test(on: &OnServer, cx: &mut App) {
    none_for_test(cx);
    also_up_for_test(on, cx);
}

/// Something leads to `on` too from now on.
#[cfg(test)]
pub(crate) fn also_up_for_test(on: &OnServer, cx: &mut App) {
    let way = Way {
        server: on.ssh.clone(),
        to: on.to.clone(),
        port: on.here,
        run: RunCell::default(),
        lease: None,
        cancelled: Arc::default(),
        up: true,
        waiting: Vec::new(),
        pages: Vec::new(),
    };
    cx.default_global::<Ways>().0.push(way);
}

/// Nothing leads to a server any more.
#[cfg(test)]
pub(crate) fn none_for_test(cx: &mut App) {
    cx.default_global::<Ways>().0.clear();
}

/// The app quits: every ssh of a page ends, as nothing else ends it on a Mac.
pub(super) fn stop_all(cx: &mut App) {
    cx.default_global::<Ways>().0.iter().for_each(|way| stop_cell(&way.run));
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
    use std::time::{Duration, Instant};

    use gpui::TestAppContext;

    use super::*;

    /// WHEN the app quits THEN the ssh of a page's way ends with it.
    #[gpui::test]
    fn the_ways_of_pages_end_with_the_app(cx: &mut TestAppContext) {
        let (_, cx) = crate::workspace::onboarding::bare_window(cx);
        let main = cx.windows()[0].downcast().expect("the workspace's window");
        let ssh = SshRef::ConfigHost { host: "lindenhof".into() };
        let on = OnServer { ssh, to: ("localhost".into(), 5173), here: 5173 };
        // A program that would run a minute, in ssh's place.
        let (program, args) = match cfg!(windows) {
            true => ("ping", vec!["-n", "61", "127.0.0.1"]),
            false => ("sleep", vec!["60"]),
        };
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        let run = Arc::new(Run::start(program.as_ref(), &args, &[]).unwrap());
        cx.update(|_, cx| {
            PortForwards::install(main, cx);
            up_for_test(&on, cx);
            *lock(&cx.global::<Ways>().0[0].run) = Some(run.clone());
        });
        assert_eq!(run.poll(), RunState::Starting);
        crate::secret_clipboard::tests::quit(cx);
        let begun = Instant::now();
        while !matches!(run.poll(), RunState::Ended { .. }) {
            assert!(begun.elapsed() < Duration::from_secs(20), "it runs on without the app");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// WHEN a way is up THEN what answers at its port here is the server's program, however this
    /// computer is called in the address; a way to the same program at another port is known as one.
    #[gpui::test]
    fn what_answers_here_is_known_by_its_server(cx: &mut TestAppContext) {
        let ssh = SshRef::ConfigHost { host: "lindenhof".into() };
        let on = OnServer { ssh: ssh.clone(), to: ("localhost".into(), 5173), here: 40123 };
        cx.update(|cx| {
            up_for_test(&on, cx);
            for url in ["http://localhost:40123/a", "http://127.0.0.1:40123/"] {
                assert_eq!(behind(url, cx).as_ref(), Some(&on), "{url}");
            }
            assert_eq!(behind("http://localhost:5173/", cx), None, "this computer's own");
            assert_eq!(behind("https://example.com:40123/", cx), None);
            let before = OnServer { here: 5173, ..on.clone() };
            assert_eq!((port_to(&before, cx), ports_to(&ssh, cx)), (Some(40123), vec![40123]));
            let other = OnServer { to: ("localhost".into(), 3000), ..on };
            assert_eq!(port_to(&other, cx), None);
        });
    }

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
