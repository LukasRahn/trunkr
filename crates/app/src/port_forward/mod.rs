//! Port forward profiles (#387): the controller that switches them on and off, tries again after a
//! drop, and turns them back on at start; the runs of their ssh ([`run`]). App-wide: quitting the
//! app ends them. Their editor is a Settings page, the title bar's quick menu switches them (#393).
//!
//! Only a click asks: a forward switched on by hand brings ssh's questions to the main window's
//! dialogs; an automatic start (a retry, the restore) never opens one, and goes off when ssh would
//! ask. A synced change never runs unasked: a forward whose fingerprint is not the one stored when
//! it was switched on here is not started again.

pub(crate) mod picture;
mod run;

use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, Global, WindowHandle, actions};
use serde_json::{Map, Value};
use trunkr_askpass::Prompter;
use trunkr_core::port_forward::{self as pf, Ended, Next};
use trunkr_core::ssh_reconnect::Reconnect;
use trunkr_core::ssh_tmux::EXEC_ENV;
use trunkr_pulse::bell::Target;

use crate::config;
use crate::launch::SftpLease;
use crate::ssh_ask::{self, SshQuestion};
use crate::workspace::{Message, Workspace};
use run::{Run, RunState};

// The editor in Settings (the Ctrl+K picker, the quick menu's "Edit forwards…"), and the title
// bar's quick menu, which opens the editor while there is no forward (#393).
actions!(workspace, [OpenPortForwards, PortForwardsMenu]);

/// For screenshots and check runs: sample forwards (on the config host `example`) added to the
/// list, and the editor opened on one of them. `show` picks it ("local", "here", "remote",
/// "socks"; none: "local") and, after a `:`, the state it is shown in with no ssh behind it
/// ("on", "connecting", "failed"): `--actions 'workspace::OpenPortForwardsTest={"show":"here:on"}'`.
/// Debug builds only.
#[cfg(debug_assertions)]
#[derive(Clone, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = workspace)]
pub struct OpenPortForwardsTest {
    #[serde(default)]
    pub show: String,
}

/// How often the runs are looked at.
pub(crate) const TICK: Duration = Duration::from_millis(250);
/// A loopback server accepts at once; Windows takes about 2 s to refuse a closed port (#391).
const PROBE: Duration = Duration::from_millis(250);

/// Where a forward is, for its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    /// Starting, or waiting `retry_in_s` to try again.
    Connecting {
        retry_in_s: Option<u64>,
    },
    On,
    /// It went off, and why.
    Failed(String),
}

/// The run of ssh, once it started; shared with the prompter, which may have to end it at once
/// (OpenSSH asks again after a Cancel, a failed login each time).
type RunCell = Arc<Mutex<Option<Arc<Run>>>>;

struct Slot {
    /// What it connects with, as it was when it was switched on here.
    fingerprint: String,
    ladder: Reconnect,
    run: RunCell,
    /// Held until ssh got through the login or ended.
    lease: Option<SftpLease>,
    /// A retry or the restore, not a switch-on by hand.
    automatic: bool,
    /// An automatic attempt hit one of ssh's questions.
    asked: Arc<AtomicBool>,
    /// The user cancelled one of ssh's questions.
    cancelled: Arc<AtomicBool>,
    retry_at: Option<Instant>,
    up: bool,
}

impl Slot {
    fn stop(&self) {
        if let Some(run) = lock(&self.run).as_ref() {
            run.stop();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn stop_cell(cell: &RunCell) {
    if let Some(run) = lock(cell).as_ref() {
        run.stop();
    }
}

/// The forwards switched on, app-wide.
pub struct PortForwards {
    /// The main window: its launcher starts ssh, its notice says what the restore did.
    main: WindowHandle<Workspace>,
    slots: HashMap<String, Slot>,
    /// Why a forward went off, until it is switched on again.
    failed: HashMap<String, String>,
    /// The pane whose agent switched each forward on (#667), until anyone switches it off or on
    /// again: its stop_port_forward may switch it off on its Allow.
    by_agent: HashMap<String, trunkr_core::layout::PaneId>,
    /// ssh's questions for the forwards switched on by hand, one dialog at a time in the main
    /// window.
    ask_tx: Sender<SshQuestion>,
    ask_rx: Receiver<SshQuestion>,
    /// A question's dialog is up: the next waits.
    asking: bool,
    /// A switch-on starts no ssh and is in this state at once ([`PortForwards::fake_starts`]).
    #[cfg(test)]
    dry: Option<Status>,
}

impl Global for PortForwards {}

/// `f` saved into `settings.portForwards`, over the entry of its id or as a new one, which
/// Settings Sync then carries along. `false`: the list has no room for a new one.
pub(crate) fn save(f: &pf::PortForward, cx: &mut App) -> bool {
    let mut room = true;
    config::update(cx, |c| {
        let mut next = c.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            match pf::saved(settings, f) {
                Some(list) => {
                    settings.insert("portForwards".into(), list.into());
                }
                None => room = false,
            }
        }
        next
    });
    room
}

/// `settings.portForwards`, as stored.
pub(crate) fn forwards(cx: &App) -> Vec<Value> {
    let settings = cx.try_global::<config::AppConfig>().and_then(|c| c.0.config.get("settings"));
    settings.map(pf::list).unwrap_or_default()
}

pub(crate) fn id_of(f: &Value) -> Option<&str> {
    f.get("id").and_then(Value::as_str)
}

fn entry(cx: &App, id: &str) -> Option<Value> {
    forwards(cx).into_iter().find(|f| id_of(f) == Some(id))
}

/// What forward `id` is called: its name, else its id.
fn name_of(cx: &App, id: &str) -> String {
    let name = entry(cx, id).and_then(|e| Some(e.get("name")?.as_str()?.to_owned()));
    name.filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_owned())
}

/// Records in `settings.portForwardsOn` (this device only) that `id` is on with `fingerprint`, or
/// that it is off.
fn set_on(cx: &mut App, id: &str, fingerprint: Option<&str>) {
    let on = config::setting_value(cx, "portForwardsOn").and_then(Value::as_object);
    let mut on: Map<String, Value> = on.cloned().unwrap_or_default();
    let before = on.clone();
    match fingerprint {
        Some(fp) => {
            on.insert(id.to_owned(), fp.into());
        }
        None => {
            on.shift_remove(id);
        }
    }
    if on != before {
        config::set_setting(cx, "portForwardsOn", Value::Object(on));
    }
}

impl PortForwards {
    /// Starts the controller for the app's life, and the restore at start.
    pub fn install(main: WindowHandle<Workspace>, cx: &mut App) {
        let (ask_tx, ask_rx) = mpsc::channel();
        let (slots, failed, by_agent) = (HashMap::new(), HashMap::new(), HashMap::new());
        let asking = false;
        cx.set_global(PortForwards {
            main,
            slots,
            failed,
            by_agent,
            ask_tx,
            ask_rx,
            asking,
            #[cfg(test)]
            dry: None,
        });
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                cx.update(tick);
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            if let Some(this) = cx.try_global::<PortForwards>() {
                this.slots.values().for_each(Slot::stop);
            }
            async {}
        })
        .detach();
        restore(cx);
    }

    pub fn status(&self, id: &str) -> Status {
        let Some(slot) = self.slots.get(id) else {
            return self.failed.get(id).map_or(Status::Off, |why| Status::Failed(why.clone()));
        };
        if let Some(at) = slot.retry_at {
            let left = at.saturating_duration_since(Instant::now()).as_secs() + 1;
            return Status::Connecting { retry_in_s: Some(left) };
        }
        if slot.up { Status::On } else { Status::Connecting { retry_in_s: None } }
    }

    /// The forwards switched on (up, starting or waiting to try again).
    pub fn on_count(&self) -> usize {
        self.slots.len()
    }

    /// Switched on by hand: ssh's questions come up as the main window's dialogs, and what it
    /// connects with now is what it may connect with until it is switched on again.
    pub fn switch_on(id: &str, cx: &mut App) {
        let Some(prompter) = prompter(id, cx) else { return };
        // As this device connects (#569): another device's key file is no change here.
        let profiles = config::ssh_profiles(cx);
        let Some(raw) = entry(cx, id) else { return };
        if cx.has_global::<PortForwards>() {
            cx.global_mut::<PortForwards>().by_agent.remove(id);
        }
        let fingerprint = pf::fingerprint(&raw, &profiles);
        set_on(cx, id, Some(&fingerprint));
        #[cfg(test)]
        {
            if let Some(status) = cx.global::<PortForwards>().dry.clone() {
                Self::fake_on(id, cx);
                if status != Status::On {
                    Self::fake_state(id, status, cx);
                }
                return;
            }
        }
        let id = id.to_owned();
        // Every switch is in the main window, whose update is running: its launcher once it ends.
        cx.defer(move |cx| start(&id, fingerprint, Some(prompter), Reconnect::default(), cx));
    }

    /// From now on a switch-on starts no ssh: the forward is `status` (on, connecting or failed)
    /// at once, as [`PortForwards::fake_on`] and [`PortForwards::fake_state`] make it.
    #[cfg(test)]
    pub(crate) fn fake_starts(status: Status, cx: &mut App) {
        cx.global_mut::<PortForwards>().dry = Some(status);
    }

    /// Forward `id` was switched on on a card of pane `pane`'s agent (#667).
    pub(crate) fn switched_on_by_agent(id: &str, pane: trunkr_core::layout::PaneId, cx: &mut App) {
        if cx.has_global::<PortForwards>() {
            cx.global_mut::<PortForwards>().by_agent.insert(id.to_owned(), pane);
        }
    }

    /// The pane whose agent switched forward `id` on, while nobody switched it since (#667).
    pub(crate) fn agent_of(&self, id: &str) -> Option<trunkr_core::layout::PaneId> {
        self.by_agent.get(id).copied()
    }

    pub fn switch_off(id: &str, cx: &mut App) {
        if cx.has_global::<PortForwards>() {
            let this = cx.global_mut::<PortForwards>();
            if let Some(slot) = this.slots.remove(id) {
                slot.stop();
            }
            this.failed.remove(id);
            this.by_agent.remove(id);
        }
        set_on(cx, id, None);
    }

    /// What forward `id` connects with while it is switched on: what it was then (#639), which a
    /// sync may have changed since.
    pub(crate) fn running_as(&self, id: &str) -> Option<&str> {
        self.slots.get(id).map(|s| s.fingerprint.as_str())
    }

    /// Forward `id` as on, as it is stored now, with no ssh behind it: a run that never started
    /// is left alone.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn fake_on(id: &str, cx: &mut App) {
        let raw = entry(cx, id).expect("a stored forward");
        let fingerprint = pf::fingerprint(&raw, &config::ssh_profiles(cx));
        let slot = Slot {
            fingerprint,
            ladder: Reconnect::default(),
            run: Arc::default(),
            lease: None,
            automatic: false,
            asked: Arc::default(),
            cancelled: Arc::default(),
            retry_at: None,
            up: true,
        };
        cx.global_mut::<PortForwards>().slots.insert(id.to_owned(), slot);
    }

    /// Forward `id` connecting (one [`PortForwards::fake_on`] made) or failed, with no ssh.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn fake_state(id: &str, status: Status, cx: &mut App) {
        let this = cx.global_mut::<PortForwards>();
        match status {
            Status::Connecting { .. } => {
                this.slots.get_mut(id).expect("one fake_on made").up = false
            }
            Status::Failed(why) => {
                this.slots.remove(id);
                this.failed.insert(id.to_owned(), why);
            }
            Status::On | Status::Off => unreachable!("fake_on and switch_off make those"),
        }
    }
}

/// What answers ssh's questions for forward `id` switched on by hand: the main window's dialogs,
/// titled with its name.
pub(crate) fn prompter(id: &str, cx: &App) -> Option<Prompter> {
    let tx = cx.try_global::<PortForwards>()?.ask_tx.clone();
    Some(ssh_ask::prompter_for(tx, |q| q, name_of(cx, id)))
}

/// It went off for `why`: no slot, the reason for its row, and off on this device.
fn fail(id: &str, why: String, cx: &mut App) {
    if cx.has_global::<PortForwards>() {
        let this = cx.global_mut::<PortForwards>();
        if let Some(slot) = this.slots.remove(id) {
            slot.stop();
        }
        this.failed.insert(id.to_owned(), why);
    }
    set_on(cx, id, None);
}

const TITLE: &str = "Port forwards";

/// `message` leads to the forwards, on Settings' Servers page.
fn about(message: Message) -> Message {
    message.at(Target::Page("Port forwards"))
}

/// [`fail`] with its row perhaps out of sight (a retry, the restore at start, a switch in the quick
/// menu): a message in the main window says which forward went off and why.
fn fail_unwatched(id: &str, why: String, cx: &mut App) {
    let line = pf::stopped_line(&name_of(cx, id), &why);
    fail(id, why, cx);
    if cx.has_global::<PortForwards>() {
        let main = cx.global::<PortForwards>().main;
        let _ = main.update(cx, |ws, _, cx| ws.say(about(Message::failed(TITLE, line)), cx));
    }
}

/// Starts forward `id`'s ssh, if it is still what `fingerprint` says. `by_hand`: the main window's
/// prompter; `None` for an automatic start, which asks nothing.
fn start(
    id: &str,
    fingerprint: String,
    by_hand: Option<Prompter>,
    ladder: Reconnect,
    cx: &mut App,
) {
    if !cx.has_global::<PortForwards>() {
        return;
    }
    let automatic = by_hand.is_none();
    // Switched on by hand too, its row may be out of sight (the quick menu's): a notice says why.
    let stop = fail_unwatched;
    let profiles = config::ssh_profiles(cx);
    let Some(raw) = entry(cx, id) else { return PortForwards::switch_off(id, cx) };
    let f = match pf::parse(&raw) {
        Ok(f) => f,
        Err(why) => return stop(id, why, cx),
    };
    if pf::fingerprint(&raw, &profiles) != fingerprint {
        return stop(id, "Changed on another device".into(), cx);
    }
    let run: RunCell = Arc::new(Mutex::new(None));
    let asked = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let prompter: Prompter = match by_hand {
        Some(inner) => {
            let (cell, cancelled) = (run.clone(), cancelled.clone());
            Arc::new(move |prompt: &str, hint: &str| {
                let answer = inner(prompt, hint);
                if answer.is_none() && hint != "none" {
                    cancelled.store(true, Ordering::SeqCst);
                    stop_cell(&cell);
                }
                answer
            })
        }
        None => {
            let (cell, asked) = (run.clone(), asked.clone());
            Arc::new(move |_: &str, hint: &str| {
                // A notice needs no answer; a question has nobody to answer it.
                if hint != "none" {
                    asked.store(true, Ordering::SeqCst);
                    stop_cell(&cell);
                }
                None
            })
        }
    };
    let main = cx.global::<PortForwards>().main;
    let made = main.update(cx, |ws, _, _| ws.forward_start(&f, &profiles, prompter));
    let mut ssh = match made {
        Ok(Ok(ssh)) => ssh,
        Ok(Err(why)) => return stop(id, why, cx),
        Err(_) => return stop(id, "The main window is closed".into(), cx),
    };
    let slot = Slot {
        fingerprint,
        ladder,
        run: run.clone(),
        lease: None,
        automatic,
        asked,
        cancelled,
        retry_at: None,
        up: false,
    };
    let this = cx.global_mut::<PortForwards>();
    if let Some(old) = this.slots.insert(id.to_owned(), slot) {
        old.stop();
    }
    this.failed.remove(id);
    // The lease may wait for the `ssh -V` verdict: off this thread.
    let made = cx.background_executor().spawn(async move {
        let lease = ssh.lease();
        // Without a lease nothing answers for an automatic attempt: it must not ask at all.
        if lease.is_none() && automatic {
            ssh.args = pf::no_questions(std::mem::take(&mut ssh.args));
            let scrub = EXEC_ENV.iter().map(|(k, v)| ((*k).to_owned(), v.map(str::to_owned)));
            ssh.env.extend(scrub);
        }
        if cfg!(windows) {
            let listens = |at| TcpStream::connect_timeout(&at, PROBE).is_ok();
            pf::pin_localhost(&f, &mut ssh.args, listens);
        }
        let spawned = Run::start(&ssh.program, &ssh.args, &ssh.env);
        if let (Some(lease), Ok(run)) = (&lease, &spawned) {
            lease.bind(run.pid());
        }
        (lease, spawned)
    });
    let id = id.to_owned();
    cx.spawn(async move |cx| {
        let (lease, spawned) = made.await;
        cx.update(|cx| {
            let this = cx.global_mut::<PortForwards>();
            // Switched off (or on again) meanwhile: what started goes again with `spawned`.
            let Some(slot) = this.slots.get_mut(&id).filter(|s| Arc::ptr_eq(&s.run, &run)) else {
                return;
            };
            match spawned {
                Ok(spawned) => {
                    *lock(&slot.run) = Some(Arc::new(spawned));
                    slot.lease = lease;
                }
                Err(e) => stop(&id, format!("Could not start ssh: {e}"), cx),
            }
        });
    })
    .detach();
}

/// The next of ssh's questions as a dialog in the main window, once the one before is answered.
/// With the main window gone it is dropped, which ssh hears as a Cancel.
fn ask_next(cx: &mut App) {
    let this = cx.global::<PortForwards>();
    let (main, asking) = (this.main, this.asking);
    // A dialog is up, unless the window went with it (the app is quitting): then the queue moves
    // on, and each question in it is dropped.
    if asking && main.is_active(cx).is_some() {
        return;
    }
    let Ok(q) = cx.global::<PortForwards>().ask_rx.try_recv() else { return };
    let done = |cx: &mut App| {
        if cx.has_global::<PortForwards>() {
            cx.global_mut::<PortForwards>().asking = false;
        }
    };
    // The app in front in another of its windows (a torn-off pane's): the question comes forward
    // too. Never over another app, where a password being typed would land in its field.
    let other = cx.active_window().filter(|w| *w != AnyWindowHandle::from(main));
    let in_front =
        other.is_some_and(|w| w.update(cx, |_, w, _| w.is_window_active()).unwrap_or(false));
    let question = q.hint != "none";
    let asking = main.update(cx, |_, window, cx| {
        if question && in_front {
            window.activate_window();
        } else if question && !window.is_window_active() {
            // Out of sight: the taskbar flashes, the Dock bounces.
            window.request_attention();
        }
        ssh_ask::ask(q, window, cx, done)
    });
    cx.global_mut::<PortForwards>().asking = asking.unwrap_or(false);
}

/// Looks at every run: up, ended (try again or stop), due to try again, or deleted meanwhile.
fn tick(cx: &mut App) {
    if !cx.has_global::<PortForwards>() {
        return;
    }
    ask_next(cx);
    // Four times a second, with no forward on: the settings are not read for that.
    if cx.global::<PortForwards>().slots.is_empty() {
        return;
    }
    let list = forwards(cx);
    let profiles = config::ssh_profiles(cx);
    let (mut gone, mut stopped, mut due) = (Vec::new(), Vec::new(), Vec::new());
    let now = Instant::now();
    let this = cx.global_mut::<PortForwards>();
    for (id, slot) in &mut this.slots {
        let Some(raw) = list.iter().find(|f| id_of(f) == Some(id.as_str())) else {
            gone.push(id.clone());
            continue;
        };
        if let Some(at) = slot.retry_at {
            if now >= at {
                due.push((id.clone(), slot.fingerprint.clone(), slot.ladder));
            }
            continue;
        }
        let Some(run) = lock(&slot.run).clone() else { continue };
        let cancelled = slot.cancelled.load(Ordering::SeqCst);
        if cancelled {
            run.stop();
        }
        match run.poll() {
            RunState::Starting => {}
            RunState::Connected => {
                slot.up = true;
                slot.lease = None;
            }
            RunState::Ended { .. } if cancelled => gone.push(id.clone()),
            RunState::Ended { code, stderr, ran_ms } => {
                let asked = slot.asked.load(Ordering::SeqCst);
                let changed = pf::fingerprint(raw, &profiles) != slot.fingerprint;
                let automatic = slot.automatic;
                let ended = Ended { code, stderr, ran_ms, asked, automatic, changed };
                slot.up = false;
                slot.lease = None;
                *lock(&slot.run) = None;
                match pf::next(slot.ladder, &ended) {
                    Next::Retry { delay_s, state } => {
                        slot.ladder = state;
                        slot.retry_at = Some(now + Duration::from_secs(delay_s));
                    }
                    Next::Stop(why) => stopped.push((id.clone(), why)),
                }
            }
        }
    }
    for id in gone {
        PortForwards::switch_off(&id, cx);
    }
    for (id, why) in stopped {
        fail_unwatched(&id, why, cx);
    }
    for (id, fingerprint, ladder) in due {
        start(&id, fingerprint, None, ladder, cx);
    }
}

/// At start: the forwards that were on when the app closed, if the setting asks for it and they
/// are as they were switched on; a notice says what came back and what stayed off.
fn restore(cx: &mut App) {
    let on = config::setting_value(cx, "portForwardsOn").cloned().unwrap_or(Value::Null);
    let list = forwards(cx);
    let profiles = config::ssh_profiles(cx);
    let enabled = config::setting(cx, "restorePortForwards", false);
    let plan = pf::restore_plan(&on, &list, &profiles, enabled);
    let kept: Map<String, Value> =
        plan.start.iter().filter_map(|id| Some((id.clone(), on.get(id)?.clone()))).collect();
    if on.as_object() != Some(&kept) && !(on.is_null() && kept.is_empty()) {
        config::set_setting(cx, "portForwardsOn", Value::Object(kept.clone()));
    }
    let name = |id: &String| {
        let f = list.iter().find(|f| id_of(f) == Some(id.as_str()));
        f.and_then(|f| f.get("name")?.as_str()).unwrap_or("?").to_owned()
    };
    let names = |ids: &[String]| ids.iter().map(name).collect::<Vec<_>>().join(", ");
    let mut said = Vec::new();
    if !plan.start.is_empty() {
        said.push(format!("Turning port forwards back on: {}", names(&plan.start)));
    }
    if !plan.changed.is_empty() {
        said.push(format!("Left off, changed on another device: {}", names(&plan.changed)));
    }
    for (id, fingerprint) in kept {
        let fingerprint = fingerprint.as_str().unwrap_or_default().to_owned();
        start(&id, fingerprint, None, Reconnect::default(), cx);
    }
    if said.is_empty() {
        return;
    }
    let text = said.join(". ");
    let main = cx.global::<PortForwards>().main;
    // Only a forward left off is a failure.
    let left_off = !plan.changed.is_empty();
    let message = if left_off { Message::failed } else { Message::news };
    let said = about(message(TITLE, text));
    let _ = main.update(cx, |ws, _, cx| ws.say(said, cx));
}
