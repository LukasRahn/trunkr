//! The one lasting connection to each server ([`trunkr_remote`]), app-wide, and the git and the gh
//! that go over it. Beside it one for the server's files, once something needs them ([`files`]), and
//! one for the steps that may take minutes ([`Second`]).
//!
//! Only after a click ssh's questions come up, as dialogs of the main window. Where ssh has nothing to
//! ask, a connection that dropped is tried again by itself while something of that server is in view,
//! and one that is off once a terminal there logged in ([`follow`]). What the user disconnected stays
//! so until the user connects it.

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gpui::{App, AppContext as _, AsyncApp, Global, Task, WindowHandle};
use serde_json::{Value, json};
use trunkr_askpass::{Prompter, tether};
use trunkr_config::paths::{SERVER_ENDS_FILE, SERVER_TRUST_FILE};
use trunkr_core::agent_tools::ssh_login;
use trunkr_core::agents::AGENTS;
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh::{SshRef, connection_of, hidden_command, profile_destination};
use trunkr_core::ssh_reconnect::{Decision, Evidence, Reconnect, exit_reason_from_log};
use trunkr_core::ssh_tmux::kept_names;
use trunkr_git::github::Gh;
use trunkr_git::run::{Call, Failed, GH_ENV, Output, Run, UNTRUSTED_REPO_ARGS, Watch};
use trunkr_git::service::Git;
use trunkr_git::trust::ServerTrust;
use trunkr_remote::{Ended, Program, Request, Runner, StartError, found_agents, loop_command};
use trunkr_sftp::fs::RemoteFs;

use crate::config;
use crate::ssh_ask::{self, Questions};
use crate::ssh_exec::lease_or_no_questions;
use crate::workspace::{Message, Workspace, say_in_main};

mod ends;
mod steps;

use ends::{Ends, Left, ToEnd};
use steps::Steps;

/// How often the connections are looked at.
const TICK: Duration = Duration::from_millis(250);
/// How long one is kept that nothing open needs any more.
const IDLE: Duration = Duration::from_secs(60);

/// How long the server's login shell may take to say which agents it finds, and how long after the
/// login it is asked: git, which the user waits for, goes first.
const FIND_FOR: Duration = Duration::from_secs(10);
const FIND_AFTER: Duration = Duration::from_millis(500);
/// How long ending a terminal there may take.
const END_FOR: Duration = Duration::from_secs(10);

/// A step that may take longer than this keeps its server connected, and goes over the second
/// connection but for the staging.
const LONG: Duration = Duration::from_secs(60);
/// How long the first such step waits for that one to come up.
const SECOND_FOR: Duration = Duration::from_secs(10);

/// Why there is no connection where ssh had a question and nobody was asked.
pub const LOGIN_NEEDED: &str = "Login needed";
const NOT_CONNECTED: &str = "Not connected";

/// Where the connection to a server is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// There is none.
    Off,
    Connecting,
    On,
    /// It dropped. The next try is at `at`, or as soon after as something of the server is in view.
    Retry {
        at: Instant,
    },
    /// Why there is none.
    Failed(String),
    /// The user disconnected it.
    Held,
}

/// What git and gh there go through: empty while there is no connection.
type Line = Arc<Mutex<Option<Arc<Runner>>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One ssh on its way up.
#[derive(Default)]
struct Attempt {
    /// Nobody clicked: it may ask nothing.
    automatic: bool,
    /// Nobody looks at it either: ssh may not even tell anything, as a key that waits for a touch.
    unseen: bool,
    /// ssh had a question that got no answer: there was nobody to ask, or the user cancelled it.
    unanswered: AtomicBool,
    /// Nobody waits for it any more.
    stop: Arc<AtomicBool>,
}

impl Attempt {
    /// What ssh's questions go to: `by_hand`, the user's dialogs. A question without an answer ends the
    /// attempt, as ssh would ask it again. So does a notice that nobody would see: ssh waits for
    /// what it says.
    fn prompter(self: &Arc<Self>, by_hand: Option<Prompter>) -> Prompter {
        let attempt = self.clone();
        Arc::new(move |prompt: &str, hint: &str| {
            let answer = by_hand.as_ref().and_then(|ask| ask(prompt, hint));
            // A notice needs none.
            if answer.is_none() && (attempt.unseen || hint != "none") {
                attempt.unanswered.store(true, Ordering::SeqCst);
                attempt.stop.store(true, Ordering::SeqCst);
            }
            answer
        })
    }
}

/// Another connection beside the lasting one, which runs one program at a time: for what may take
/// minutes, a push or a commit with hooks, so that nothing else on the server waits for it.
#[derive(Default)]
enum Second {
    /// Nothing needed it yet, or it dropped.
    #[default]
    Off,
    /// A step waits for it.
    Wanted,
    /// `slow`: a step waited its time for it, and no other one does.
    Opening {
        attempt: Arc<Attempt>,
        slow: bool,
    },
    On(Arc<Runner>),
    /// It does not come up without a question, so the first one does it all.
    Never,
}

impl Second {
    fn end(&mut self) {
        match std::mem::take(self) {
            Second::Opening { attempt, .. } => attempt.stop.store(true, Ordering::SeqCst),
            Second::On(runner) => runner.close(),
            Second::Off | Second::Wanted | Second::Never => {}
        }
    }

    /// What became of `attempt`. One given up meanwhile goes again.
    fn answered(&mut self, attempt: &Arc<Attempt>, made: Result<Runner, StartError>) {
        if matches!(self, Second::Opening { attempt: now, .. } if Arc::ptr_eq(now, attempt)) {
            *self = made.map_or(Second::Never, |runner| Second::On(Arc::new(runner)));
        }
    }
}

/// The files of a server, or one line that says why there is no way to them.
pub type Reached = Result<Arc<RemoteFs>, String>;

/// The way to a server's files: an SFTP connection of its own.
#[derive(Default)]
struct Files {
    open: Option<Arc<RemoteFs>>,
    /// Its ssh on its way up.
    opening: Option<Arc<Attempt>>,
    /// Who waits for it.
    waits: Vec<Sender<Reached>>,
    /// The user connected the server by a click, and its files were not asked for since.
    clicked: bool,
    /// What a test puts in ssh's place.
    #[cfg(test)]
    fake: Option<Reached>,
}

impl Files {
    /// The connection, while it stands.
    fn standing(&self) -> Option<Arc<RemoteFs>> {
        self.open.clone().filter(|fs| fs.session().closed().is_none())
    }

    fn end(&mut self) {
        if let Some(attempt) = self.opening.take() {
            attempt.stop.store(true, Ordering::SeqCst);
        }
        if let Some(fs) = self.open.take() {
            fs.session().disconnect();
        }
        self.tell(&Err(NOT_CONNECTED.into()));
    }

    fn tell(&mut self, reached: &Reached) {
        for waits in self.waits.drain(..) {
            let _ = waits.try_send(reached.clone());
        }
    }

    /// What became of `attempt`.
    fn answered(&mut self, attempt: &Arc<Attempt>, reached: Reached) {
        // Given up meanwhile, and maybe begun anew: what came up goes again.
        if !self.opening.as_ref().is_some_and(|now| Arc::ptr_eq(now, attempt)) {
            if let Ok(fs) = reached {
                fs.session().disconnect();
            }
            return;
        }
        self.opening = None;
        let reached = reached.map_err(|why| match attempt.unanswered.load(Ordering::SeqCst) {
            true if attempt.automatic => LOGIN_NEEDED.into(),
            true => NOT_CONNECTED.into(),
            false => why,
        });
        self.open = reached.as_ref().ok().cloned();
        self.tell(&reached);
    }
}

/// A server, by one way to connect to it.
struct Server {
    link: Link,
    /// How it is connected ([`connection_of`]).
    connection: Value,
    line: Line,
    second: Arc<Mutex<Second>>,
    /// What runs or waits over the two and may take minutes.
    steps: Steps,
    git: Arc<Git>,
    gh: Arc<Gh>,
    ladder: Reconnect,
    attempt: Option<Arc<Attempt>>,
    /// Since when nothing open needs it.
    idle: Option<Instant>,
    /// The commands of agents that a login shell finds there. `None`: it did not say.
    agents: Option<Vec<String>>,
    /// Whether it has the tmux its terminals run on in. `None`: it did not say.
    tmux: Option<bool>,
    files: Files,
}

/// Where ssh logs in with `profile`, whichever way that spells it (`ssh://…`): the server's name in the
/// list of repositories trusted there. The first `/` of a key begins the folder, so none is in it.
fn login_of(profile: &Value) -> String {
    let (host, user, port) = ssh_login(profile);
    profile_destination(&json!({"host": host, "user": user, "port": port})).replace('/', "%2F")
}

impl Server {
    fn new(profile: &Value, trust: &ServerTrust) -> Server {
        let (line, second, steps) = (Line::default(), Arc::default(), Steps::default());
        let id = id_of(profile).unwrap_or_default();
        let trust = trust.on(&login_of(profile));
        let git = Git::on_server(run_over(&line, &second, &steps, Program::Git), trust, id);
        Server {
            link: Link::Off,
            connection: connection_of(profile),
            git: Arc::new(git),
            // gh is told of the repository by name and runs in none.
            gh: Arc::new(Gh::new(run_over(&line, &second, &steps, Program::Gh), "/")),
            line,
            second,
            steps,
            ladder: Reconnect::default(),
            attempt: None,
            idle: None,
            agents: None,
            tmux: None,
            files: Files::default(),
        }
    }

    /// Ends what there is of a connection. From here on it is `link`.
    fn end(&mut self, link: Link) {
        self.end_for_another(link);
        lock(&self.second).end();
    }

    /// The same before another try to connect, but for a second connection that still stands: while
    /// there is a step it stays, as the server would end that with it.
    fn end_for_another(&mut self, link: Link) {
        if let Some(attempt) = self.attempt.take() {
            attempt.stop.store(true, Ordering::SeqCst);
        }
        if let Some(runner) = lock(&self.line).take() {
            runner.close();
        }
        let mut second = lock(&self.second);
        let stands = matches!(&*second, Second::On(runner) if runner.ended().is_none());
        if !(stands && self.steps.any()) {
            second.end();
        }
        drop(second);
        self.files.end();
        self.link = link;
    }

    /// What became of the attempt that ran, for the server called `name`.
    fn answered(&mut self, made: Result<Runner, StartError>, name: &str, now: Instant) {
        let Some(attempt) = self.attempt.take() else { return };
        let unanswered = attempt.unanswered.load(Ordering::SeqCst);
        self.link = match made {
            _ if unanswered && attempt.automatic => Link::Failed(LOGIN_NEEDED.into()),
            _ if unanswered => Link::Off,
            Ok(runner) => {
                *lock(&self.line) = Some(Arc::new(runner));
                Link::On
            }
            Err(StartError::Ended(ended)) if attempt.automatic => return self.dropped(&ended, now),
            Err(why) => Link::Failed(why.text(name)),
        };
    }

    /// Its ssh ended by itself: another try in a while, unless that cannot help. A refused login is
    /// one that cannot.
    fn dropped(&mut self, ended: &Ended, now: Instant) {
        lock(&self.line).take();
        // Nobody ends the loop there by hand, so a clean exit is a drop too.
        let code = if ended.code == 0 { 255 } else { ended.code };
        let why = Evidence::Log(exit_reason_from_log(&ended.stderr));
        self.link = match self.ladder.on_exit(code, why, ended.ran_ms) {
            Decision::Retry { delay_s, state, .. } => {
                self.ladder = state;
                Link::Retry { at: now + Duration::from_secs(delay_s) }
            }
            Decision::Manual(_) => Link::Failed(ended.text()),
        };
    }

    /// Whether a step waits for the second connection.
    fn wants_second(&self) -> bool {
        self.link == Link::On && matches!(*lock(&self.second), Second::Wanted)
    }

    /// Whether it dropped, and the wait for the next try is over.
    fn is_due(&self, now: Instant) -> bool {
        matches!(self.link, Link::Retry { at } if now >= at)
    }

    /// A look at it. `open`: something open needs it. True when its link changed.
    fn look(&mut self, open: bool, now: Instant) -> bool {
        let ended = lock(&self.line).as_ref().and_then(|runner| runner.ended());
        if let Some(ended) = &ended {
            self.dropped(ended, now);
        }
        // The user may leave a step alone, but the server would end it with its connection.
        if open || self.steps.any() {
            self.idle = None;
            return ended.is_some();
        }
        let since = *self.idle.get_or_insert(now);
        if now.duration_since(since) < IDLE {
            return ended.is_some();
        }
        if matches!(self.link, Link::On | Link::Retry { .. }) {
            self.end(Link::Off);
            return true;
        }
        // Where the first one did not come back, the second may have stayed for a step.
        lock(&self.second).end();
        ended.is_some()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.end(Link::Off);
    }
}

/// The second connection of the server `line` leads to, which is opened for the first step that needs
/// it. `None`: there is none.
fn beside(
    line: &Line,
    second: &Mutex<Second>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Arc<Runner>> {
    let until = Instant::now() + SECOND_FOR;
    while lock(line).is_some() && !cancelled() && Instant::now() < until {
        match &mut *lock(second) {
            Second::Never | Second::Opening { slow: true, .. } => return None,
            Second::On(runner) if runner.ended().is_none() => return Some(runner.clone()),
            // The next tick opens it.
            off @ (Second::Off | Second::On(_)) => *off = Second::Wanted,
            Second::Wanted | Second::Opening { .. } => {}
        }
        thread::sleep(Duration::from_millis(50));
    }
    if let Second::Opening { slow, .. } = &mut *lock(second) {
        *slow |= Instant::now() >= until;
    }
    None
}

/// git or gh on the server `line` leads to. What may take minutes is among the `steps`, and goes
/// over `second`; the staging does not, as nobody wants to wait for a push elsewhere with it.
fn run_over(line: &Line, second: &Arc<Mutex<Second>>, steps: &Steps, program: Program) -> Run {
    let (line, second, steps) = (line.clone(), second.clone(), steps.clone());
    Box::new(move |call: &Call| {
        let cancelled = || call.watch.is_some_and(Watch::cancelled);
        let step = (call.opts.timeout > LONG).then(|| steps.begin(call));
        let apart = step.as_ref().is_some_and(|step| !step.is_short);
        let runner = apart.then(|| beside(&line, &second, &cancelled)).flatten();
        let runner = runner.or_else(|| lock(&line).clone()).ok_or(Failed::Lost)?;
        if let Some(step) = &step {
            step.goes_over(&runner);
        }
        // The guard once more, as for the git of this device.
        let (guard, own): (&[&str], &[(&str, &str)]) = match program {
            Program::Git => (&UNTRUSTED_REPO_ARGS, &[]),
            _ => (&[], &GH_ENV),
        };
        let args: Vec<&str> = guard.iter().chain(call.args).copied().collect();
        let env: Vec<(&str, &str)> = own.iter().chain(call.opts.env).copied().collect();
        let out = runner.run(&Request {
            program,
            args: &args,
            folder: call.cwd,
            env: &env,
            stdin: call.stdin,
            limit: call.opts.timeout,
            max_out: call.opts.max_out,
            tail: call.tail,
            cancelled: &cancelled,
            begins: &|| {
                if let Some(step) = &step {
                    step.runs();
                }
                if let Some(watch) = call.watch {
                    watch.begins();
                }
            },
        });
        let out = out.map_err(|failed| match failed {
            trunkr_remote::Failed::NoProgram | trunkr_remote::Failed::NoTemp => Failed::Spawn,
            trunkr_remote::Failed::NoFolder => Failed::NoFolder,
            trunkr_remote::Failed::TimedOut => Failed::TimedOut,
            trunkr_remote::Failed::Cancelled => Failed::Cancelled,
            trunkr_remote::Failed::Lost => Failed::Lost,
        })?;
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(Output {
            code: out.code,
            stdout: text(out.stdout),
            stderr: text(out.stderr),
            cut: out.cut,
        })
    })
}

/// The connections, by the id of the SSH profile.
pub struct Servers {
    /// The main window: its launcher starts ssh, and it hears of every change.
    main: WindowHandle<Workspace>,
    trust: ServerTrust,
    ends: Ends,
    by_profile: HashMap<String, Server>,
    /// The servers something open is on, those of them a terminal is logged in to, and the one of
    /// what the user looks at.
    open: HashSet<String>,
    logged_in: HashSet<String>,
    in_view: Option<String>,
}

impl Global for Servers {}

fn id_of(profile: &Value) -> Option<&str> {
    profile.get("id").and_then(Value::as_str)
}

fn profile(id: &str, cx: &App) -> Option<Value> {
    config::ssh_profiles(cx).into_iter().find(|p| id_of(p) == Some(id))
}

/// What the server of SSH profile `id` is called. `None`: this device has no such profile.
pub fn name(id: &str, cx: &App) -> Option<String> {
    let p = profile(id, cx)?;
    let name = p.get("name").and_then(Value::as_str).filter(|name| !name.is_empty());
    Some(visible_name(&name.map_or_else(|| profile_destination(&p), str::to_owned)))
}

/// The connection to server `id`.
pub fn link(id: &str, cx: &App) -> Link {
    let server = cx.try_global::<Servers>().and_then(|this| this.by_profile.get(id));
    server.map_or(Link::Off, |server| server.link.clone())
}

/// The git of server `id`. While it is not connected every call of it is [`Failed::Lost`].
pub fn git(id: &str, cx: &mut App) -> Arc<Git> {
    on(id, cx, |server| server.git.clone())
}

/// The gh of server `id`, with the sign-in it has there.
pub fn gh(id: &str, cx: &mut App) -> Arc<Gh> {
    on(id, cx, |server| server.gh.clone())
}

/// The commands of agents a login shell on server `id` finds. `None`: it is not known.
pub fn agents(id: &str, cx: &App) -> Option<Vec<String>> {
    cx.try_global::<Servers>()?.by_profile.get(id)?.agents.clone()
}

/// What the step on `folder` of server `id` waits for, where that is another one's end: what this
/// one is called, and its folder.
pub fn waits_for(id: &str, folder: &str, cx: &App) -> Option<(&'static str, String)> {
    cx.try_global::<Servers>()?.by_profile.get(id)?.steps.waits_for(folder)
}

/// Whether a terminal here is logged in to server `id`.
pub fn has_login(id: &str, cx: &App) -> bool {
    cx.try_global::<Servers>().is_some_and(|this| this.logged_in.contains(id))
}

/// Whether server `id` is known to have no tmux, so that a terminal there ends with its connection.
pub fn has_no_tmux(id: &str, cx: &App) -> bool {
    let server = cx.try_global::<Servers>().and_then(|servers| servers.by_profile.get(id));
    server.is_some_and(|server| server.tmux == Some(false))
}

/// The files of server `id`, over a connection that stays open beside the lasting one, and ends
/// with it. By the user's click only: ssh may ask its questions.
pub fn files(id: &str, cx: &mut App) -> Receiver<Reached> {
    files_by(id, true, cx)
}

/// [`files`] with no click on them. ssh may ask only if the user connected the server by one, and
/// its files are needed for the first time since.
pub fn files_quietly(id: &str, cx: &mut App) -> Receiver<Reached> {
    let clicked = on(id, cx, |server| std::mem::take(&mut server.files.clicked));
    files_by(id, clicked, cx)
}

fn files_by(id: &str, by_hand: bool, cx: &mut App) -> Receiver<Reached> {
    let (tell, told) = async_channel::bounded(1);
    let runs = on(id, cx, |server| {
        let files = &mut server.files;
        #[cfg(test)]
        if let Some(fake) = &files.fake {
            let _ = tell.try_send(fake.clone());
            return true;
        }
        if let Some(fs) = files.standing() {
            let _ = tell.try_send(Ok(fs));
            return true;
        }
        files.waits.push(tell);
        // One that may not ask gives way to a click.
        files.opening.as_ref().is_some_and(|attempt| !(by_hand && attempt.automatic))
    });
    if !runs {
        let id = id.to_owned();
        // The click may be in the main window's own update, and its launcher is asked.
        cx.defer(move |cx| open_files(&id, by_hand, cx));
    }
    told
}

/// Starts the ssh for the files of server `id`.
fn open_files(id: &str, by_hand: bool, cx: &mut App) {
    let attempt = Arc::new(Attempt { automatic: !by_hand, unseen: !by_hand, ..Attempt::default() });
    on(id, cx, |server| {
        if let Some(before) = server.files.opening.replace(attempt.clone()) {
            before.stop.store(true, Ordering::SeqCst);
        }
    });
    let mut ssh = match files_start(id, &attempt, cx) {
        Ok(ssh) => ssh,
        Err(why) => return on(id, cx, |server| server.files.answered(&attempt, Err(why))),
    };
    let ends = attempt.stop.clone();
    let opened = cx.background_spawn(async move {
        // Held until the login is through or failed.
        let lease = lease_or_no_questions(&mut ssh);
        let bind = |pid| {
            if let Some(lease) = &lease {
                lease.bind(pid);
            }
        };
        let (program, args, env) = (&ssh.program, &ssh.args, &ssh.env);
        let session = trunkr_sftp::connect::start_until(program, args, env, Some(ends), bind)?;
        let home = session.realpath(".").unwrap_or_else(|_| "/".into());
        Ok::<_, trunkr_sftp::Error>(Arc::new(RemoteFs::with_home(session, &home)))
    });
    let id = id.to_owned();
    cx.spawn(async move |cx| {
        let opened = opened.await.map_err(|e| e.message);
        cx.update(|cx| on(&id, cx, |server| server.files.answered(&attempt, opened)));
    })
    .detach();
}

fn files_start(
    id: &str,
    attempt: &Arc<Attempt>,
    cx: &mut App,
) -> Result<crate::launch::SftpStart, String> {
    let name = name(id, cx).ok_or(trunkr_core::projects::NO_SERVER)?;
    let by_hand = match attempt.automatic {
        true => None,
        // They log in on their own, after the server itself did.
        false => {
            let label = format!("Files on {name}");
            Some(ssh_ask::main_prompter(label, cx).ok_or(NOT_CONNECTED)?)
        }
    };
    let prompter = attempt.prompter(by_hand);
    let main = cx.try_global::<Servers>().ok_or(NOT_CONNECTED)?.main;
    let (to, profiles) = (SshRef::Profile { id: id.into() }, config::ssh_profiles(cx));
    let made = main.update(cx, |ws, _, _| ws.sftp_start(&to, &profiles, prompter));
    made.unwrap_or_else(|_| Err("The main window is closed".into()))
}

/// Ends the terminal that a pane with the id `session`, called `title`, kept running on server
/// `id`. `false`: nobody knows whether it did. Then it ends once that server is connected again,
/// unless a pane is on it by then ([`take_back`]).
pub fn end_terminal(id: &str, session: &str, title: &str, cx: &mut App) -> Task<bool> {
    let names = kept_names(session);
    let p = profile(id, cx).filter(|_| !names.is_empty() && cx.has_global::<Servers>());
    let Some(p) = p else { return Task::ready(names.is_empty()) };
    let off = cx.global_mut::<Servers>().ends.add(id, &login_of(&p), session, title);
    let Some(runner) = on(id, cx, |server| lock(&server.line).clone()) else {
        cx.global_mut::<Servers>().ends.save();
        return Task::ready(false);
    };
    let stop = off.clone();
    let ends = cx.background_spawn(async move {
        let stopped = || stop.load(Ordering::SeqCst);
        // tmux takes a name for the start of one, unless a `=` says otherwise.
        let mut ends = names.iter().map(|name| {
            let target = format!("={name}");
            let args = ["kill-session", "-t", target.as_str()];
            match run_there(&runner, Program::Tmux, &args, END_FOR, &stopped) {
                // One it does not have is over, and without tmux it ended with the connection: a
                // pane looks for tmux in the same folders (`PROGRAM_FOLDERS`).
                Ok(_) | Err(trunkr_remote::Failed::NoProgram) => true,
                Err(_) => false,
            }
        });
        ends.all(|ended| ended)
    });
    let (id, session) = (id.to_owned(), session.to_owned());
    cx.spawn(async move |cx| {
        let ended = ends.await;
        cx.update(|cx| {
            let ends = &mut cx.global_mut::<Servers>().ends;
            // Taken back, it may be on the list anew.
            if ended && !off.load(Ordering::SeqCst) {
                ends.take_off(&id, &session);
            }
            ends.save();
        });
        ended
    })
}

/// A pane is on the terminal `session` of server `id`: whatever was to end it no longer does.
pub fn take_back(id: &str, session: &str, cx: &mut App) {
    if cx.has_global::<Servers>() {
        let ends = &mut cx.global_mut::<Servers>().ends;
        ends.take_off(id, session);
        ends.save();
    }
}

/// Ends what was to end on server `id` while nothing could tell it, now that `runner` can.
async fn end_left(id: &str, runner: &Arc<Runner>, cx: &mut AsyncApp) {
    let left = cx.update(|cx| {
        let Some(login) = profile(id, cx).map(|p| login_of(&p)) else { return Vec::new() };
        let Servers { ends, main, .. } = cx.global::<Servers>();
        let (mut left, main) = (ends.on(id, &login), *main);
        // The panes of the last run were there before this list was read.
        let _ = main.update(cx, |ws, _, _| left.retain(|end| !ws.has_terminal(id, &end.session)));
        left
    });
    if left.is_empty() {
        return;
    }
    let (runner, ahead) = (runner.clone(), runner.ahead());
    let list = cx.background_spawn(async move {
        run_there(&runner, Program::Tmux, &["ls", "-F", ends::FORMAT], END_FOR, &|| false)
    });
    let list = match list.await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
        Err(trunkr_remote::Failed::NoProgram) => String::new(),
        Err(_) => return,
    };
    cx.update(|cx| {
        for ToEnd { session, title, closed } in left {
            let became = ends::left(&list, &session, closed, ahead);
            if became == Left::Untouched {
                end_terminal(id, &session, &title, cx).detach();
                continue;
            }
            take_back(id, &session, cx);
            // The user was told that it ends now.
            if became == Left::Used
                && let Some(name) = name(id, cx)
            {
                let line = format!("Still running on {name}, opened again since");
                let title = if title.is_empty() { name } else { title };
                say_in_main(cx, Message::news(title, line));
            }
        }
    });
}

fn run_there(
    runner: &Runner,
    program: Program,
    args: &[&str],
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<trunkr_remote::Output, trunkr_remote::Failed> {
    runner.run(&Request {
        program,
        args,
        folder: "/",
        env: &[],
        stdin: None,
        limit,
        max_out: 64 * 1024,
        tail: false,
        cancelled,
        begins: &|| {},
    })
}

/// Ends what is left to end on server `id`, which just connected, then asks it for its tmux, and its
/// login shell which agents it finds.
pub fn find_agents(id: &str, cx: &mut App) -> Task<()> {
    let Some(runner) = on(id, cx, |server| lock(&server.line).clone()) else {
        return Task::ready(());
    };
    let id = id.to_owned();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIND_AFTER).await;
        end_left(&id, &runner, cx).await;
        let asked = runner.clone();
        let found = cx.background_spawn(async move {
            let tmux = match run_there(&asked, Program::Tmux, &["-V"], END_FOR, &|| false) {
                Ok(_) => Some(true),
                Err(trunkr_remote::Failed::NoProgram) => Some(false),
                Err(_) => None,
            };
            let commands = AGENTS.iter().flat_map(|def| def.commands.iter().chain(&def.needs));
            let commands: Vec<&str> = commands.copied().collect();
            let out = run_there(&asked, Program::FindAgents, &commands, FIND_FOR, &|| false).ok();
            let said = out.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
            let found = said.as_deref().and_then(|said| found_agents(said, &commands));
            let found = found.map(|all| all.into_iter().map(str::to_owned).collect::<Vec<_>>());
            (tmux, found)
        });
        let (tmux, found) = found.await;
        cx.update(|cx| {
            let ours = on(&id, cx, |server| {
                let line = lock(&server.line).clone();
                let ours = line.is_some_and(|now| Arc::ptr_eq(&now, &runner));
                if ours {
                    (server.tmux, server.agents) = (tmux, found);
                }
                ours
            });
            if ours {
                changed(cx);
            }
        });
    })
}

/// `of` the server `id`; of one never connected where this device does not know it.
fn on<T>(id: &str, cx: &mut App, of: impl FnOnce(&mut Server) -> T) -> T {
    match profile(id, cx).filter(|_| cx.has_global::<Servers>()) {
        Some(p) => {
            let Servers { by_profile, trust, .. } = cx.global_mut::<Servers>();
            of(by_profile.entry(id.to_owned()).or_insert_with(|| Server::new(&p, trust)))
        }
        None => of(&mut Server::new(&json!({"id": id}), &ServerTrust::open(None))),
    }
}

impl Servers {
    /// Starts the look at the connections, for the app's life. Nothing connects by itself.
    pub fn install(main: WindowHandle<Workspace>, cx: &mut App) {
        Questions::install(main, cx);
        let file = |name| config::data_dir(cx).map(|dir| dir.join(name));
        let (trust, mut ends) = (file(SERVER_TRUST_FILE), Ends::open(file(SERVER_ENDS_FILE)));
        ends.keep(|id| profile(id, cx).is_some());
        cx.set_global(Servers {
            main,
            trust: ServerTrust::open(trust),
            ends,
            by_profile: HashMap::new(),
            open: HashSet::new(),
            logged_in: HashSet::new(),
            in_view: None,
        });
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                cx.update(tick);
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            if cx.has_global::<Servers>() {
                let this = cx.global_mut::<Servers>();
                // Those still waiting for their turn too.
                this.ends.save();
                this.by_profile.clear();
            }
            async {}
        })
        .detach();
    }

    /// Connects server `id`, by the user's click: ssh's questions are the main window's dialogs.
    pub fn connect(id: &str, cx: &mut App) {
        let Some(name) = name(id, cx) else { return };
        let Some(prompter) = ssh_ask::main_prompter(name, cx) else { return };
        let id = id.to_owned();
        // The click may be in the main window's own update, and its launcher is asked.
        cx.defer(move |cx| {
            let busy = on(&id, cx, |server| {
                let by_hand = server.attempt.as_ref().is_some_and(|attempt| !attempt.automatic);
                server.ladder = Reconnect::default();
                by_hand || server.link == Link::On
            });
            if !busy {
                start(&id, Some(prompter), false, cx);
            }
            on(&id, cx, |server| server.files.clicked = true);
        });
    }

    /// Ends the connection to server `id` until the user connects it again.
    pub fn disconnect(id: &str, cx: &mut App) {
        on(id, cx, |server| server.end(Link::Held));
        changed(cx);
    }

    /// What is open: the servers it is on, the one of what the user looks at, and where terminals are
    /// `logged_in`. A connection nothing needs any more ends after a minute, and only the one in view
    /// is tried again.
    pub fn in_use(
        open: HashSet<String>,
        in_view: Option<String>,
        logged_in: HashSet<String>,
        cx: &mut App,
    ) {
        let Some(this) = cx.try_global::<Servers>() else { return };
        if (&this.open, &this.in_view) != (&open, &in_view) {
            let this = cx.global_mut::<Servers>();
            (this.open, this.in_view) = (open, in_view);
        }
        if cx.global::<Servers>().logged_in != logged_in {
            cx.global_mut::<Servers>().logged_in = logged_in;
            // Git and Files say another thing beside a terminal that works.
            changed(cx);
        }
    }
}

/// A terminal on server `id` got through the login: Git and Files go along with it, if ssh has
/// nothing to ask for them. What the user disconnected stays so.
pub fn follow(id: &str, cx: &mut App) {
    if !cx.has_global::<Servers>() {
        return;
    }
    let id = id.to_owned();
    // The main window is in an update of its own, and its launcher is asked.
    cx.defer(move |cx| {
        if matches!(link(&id, cx), Link::Off | Link::Retry { .. } | Link::Failed(_)) {
            start(&id, None, true, cx);
        }
    });
}

/// Starts the ssh of server `id`. `by_hand`: what the user is asked with; `None` for a try by itself,
/// `unseen` where nobody looks at that.
fn start(id: &str, by_hand: Option<Prompter>, unseen: bool, cx: &mut App) {
    let Some(p) = profile(id, cx).filter(|_| cx.has_global::<Servers>()) else { return };
    let attempt = Arc::new(Attempt { automatic: by_hand.is_none(), unseen, ..Attempt::default() });
    let prompter = attempt.prompter(by_hand);
    let main = cx.global::<Servers>().main;
    let made = main.update(cx, |ws, _, _| ws.server_start(&p, &loop_command(), prompter));
    let made = made.unwrap_or_else(|_| Err("The main window is closed".into()));
    let ssh = on(id, cx, |server| {
        server.end_for_another(Link::Connecting);
        server.attempt = Some(attempt.clone());
        made.map_err(|why| server.end_for_another(Link::Failed(why))).ok()
    });
    changed(cx);
    let Some(ssh) = ssh else { return };
    let made = come_up(ssh, &attempt, cx);
    let id = id.to_owned();
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| {
            let name = name(&id, cx).unwrap_or_default();
            let ours = on(&id, cx, |server| {
                // Disconnected, or started anew, meanwhile: what came up goes again.
                let ours = server.attempt.as_ref().is_some_and(|now| Arc::ptr_eq(now, &attempt));
                if ours {
                    server.answered(made, &name, Instant::now());
                }
                ours
            });
            if ours {
                settled(&id, cx);
                find_agents(&id, cx).detach();
            }
        });
    })
    .detach();
}

/// The window shows what became of the connection to server `id`. One that stands says to the
/// terminals waiting for their next try that the server answers.
fn settled(id: &str, cx: &mut App) {
    changed(cx);
    if link(id, cx) == Link::On {
        let id = id.to_owned();
        cx.defer(move |cx| {
            let main = cx.global::<Servers>().main;
            let _ = main.update(cx, |ws, _, cx| ws.server_answers(&id, cx));
        });
    }
}

/// Starts the second ssh of server `id`, which is connected. Nobody clicked, so it may ask nothing.
fn start_second(id: &str, cx: &mut App) {
    let Some(p) = profile(id, cx) else { return };
    let attempt = Arc::new(Attempt { automatic: true, unseen: true, ..Attempt::default() });
    let (main, prompter) = (cx.global::<Servers>().main, attempt.prompter(None));
    let made = main.update(cx, |ws, _, _| ws.server_start(&p, &loop_command(), prompter));
    let ssh = made.ok().and_then(Result::ok);
    let opening = |_| Second::Opening { attempt: attempt.clone(), slow: false };
    let next = ssh.as_ref().map_or(Second::Never, opening);
    on(id, cx, |server| *lock(&server.second) = next);
    let Some(ssh) = ssh else { return };
    let (made, id) = (come_up(ssh, &attempt, cx), id.to_owned());
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| on(&id, cx, |server| lock(&server.second).answered(&attempt, made)));
    })
    .detach();
}

/// Starts `ssh`, and waits until the loop behind it speaks or it failed.
fn come_up(
    mut ssh: crate::launch::SftpStart,
    attempt: &Arc<Attempt>,
    cx: &App,
) -> Task<Result<Runner, StartError>> {
    // The lease may wait for the `ssh -V` verdict, and on Linux ssh ends with the thread that
    // started it: this one stays.
    let spawned = cx.background_executor().spawn(async move {
        let lease = lease_or_no_questions(&mut ssh);
        let mut command = hidden_command(&ssh.program, &ssh.args, &ssh.env);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = tether::spawn(&mut command)?;
        if let Some(lease) = &lease {
            lease.bind(child.id());
        }
        Ok::<_, std::io::Error>((lease, child))
    });
    let waits = attempt.clone();
    cx.background_spawn(async move {
        match spawned.await {
            Ok((lease, child)) => {
                let (say, said) = async_channel::bounded(1);
                // Somebody may think about a password for long.
                thread::spawn(move || {
                    let made = Runner::start(child, &waits.stop);
                    drop(lease);
                    let _ = say.send_blocking(made);
                });
                said.recv().await.unwrap_or(Err(StartError::Stopped))
            }
            Err(e) => {
                let stderr = format!("Could not start ssh: {e}");
                Err(StartError::Ended(Ended { code: -1, stderr, ran_ms: 0 }))
            }
        }
    })
}

/// The window shows what became of a connection.
fn changed(cx: &mut App) {
    // Who changed it may be a click in that window.
    cx.defer(|cx| {
        if let Some(main) = cx.try_global::<Servers>().map(|this| this.main) {
            let _ = main.update(cx, |ws, _, cx| ws.servers_changed(cx));
        }
    });
}

/// Looks at every connection: dropped, due to be tried again, needed by nothing, or to a server whose
/// profile is gone or says another one now.
fn tick(cx: &mut App) {
    ssh_ask::ask_next(cx);
    let Some(main) = cx.try_global::<Servers>().map(|this| this.main) else { return };
    let _ = main.update(cx, |ws, _, cx| ws.look_for_logins(cx));
    if cx.global::<Servers>().by_profile.is_empty() {
        return;
    }
    let profiles = config::ssh_profiles(cx);
    let now = Instant::now();
    let Servers { by_profile, open, in_view, .. } = cx.global_mut::<Servers>();
    let before = by_profile.len();
    by_profile.retain(|id, server| {
        let p = profiles.iter().find(|p| id_of(p) == Some(id));
        p.is_some_and(|p| connection_of(p) == server.connection)
    });
    let mut news = by_profile.len() != before;
    let (mut due, mut wanted, mut moved) = (None, Vec::new(), false);
    for (id, server) in by_profile {
        news |= server.look(open.contains(id), now);
        moved |= server.steps.moved();
        if in_view.as_ref() == Some(id) && server.is_due(now) {
            due = Some(id.clone());
        }
        if server.wants_second() {
            wanted.push(id.clone());
        }
    }
    if news {
        changed(cx);
    } else if moved {
        let _ = main.update(cx, |ws, _, cx| ws.steps_moved(cx));
    }
    if let Some(id) = due {
        start(&id, None, false, cx);
    }
    for id in wanted {
        start_second(&id, cx);
    }
}

#[cfg(test)]
impl Servers {
    /// From here on server `id` is `link`, and its git is `git` where one is given. No ssh is behind it.
    pub(crate) fn fake(id: &str, link: Link, git: Option<Git>, cx: &mut App) {
        on(id, cx, |server| {
            server.link = link;
            if let Some(git) = git {
                server.git = Arc::new(git);
            }
        });
        settled(id, cx);
    }

    /// The terminals that are to end on server `id`.
    pub(crate) fn to_end(id: &str, cx: &App) -> Vec<String> {
        let login = login_of(&profile(id, cx).unwrap());
        let ends = cx.global::<Servers>().ends.on(id, &login);
        ends.into_iter().map(|end| end.session).collect()
    }

    /// From here on whoever asks for the files of server `id` gets `reached`. No ssh is behind it.
    pub(crate) fn fake_files(id: &str, reached: Reached, cx: &mut App) {
        on(id, cx, |server| server.files.fake = Some(reached));
    }

    /// Server `id` has tmux, or is known to have none.
    pub(crate) fn fake_tmux(id: &str, has: bool, cx: &mut App) {
        on(id, cx, |server| server.tmux = Some(has));
    }

    /// A login shell on server `id` finds the agents `commands`.
    pub(crate) fn fake_agents(id: &str, commands: &[&str], cx: &mut App) {
        let found = commands.iter().map(|command| (*command).to_owned()).collect();
        on(id, cx, |server| server.agents = Some(found));
        changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let profile = json!({"id": "p1", "name": "build-box", "host": "build.example"});
        Server::new(&profile, &ServerTrust::open(None))
    }

    fn ended(stderr: &str) -> Ended {
        Ended { code: 255, stderr: stderr.into(), ran_ms: 5_000 }
    }

    const DROP: &str = "client_loop: send disconnect: Connection reset by peer";
    const REFUSED: &str = "me@build.example: Permission denied (publickey,password).";

    /// What the user disconnected stays so, whatever its ssh says while it ends, and however often the
    /// connections are looked at.
    #[test]
    fn a_disconnect_is_not_undone_by_a_look() {
        let mut server = server();
        let (now, attempt) = (Instant::now(), Arc::new(Attempt::default()));
        server.attempt = Some(attempt.clone());
        server.end(Link::Held);
        assert!(attempt.stop.load(Ordering::SeqCst), "its ssh ends");
        server.answered(Err(StartError::Ended(ended(DROP))), "build-box", now);
        for wait in [0, 1, 3600] {
            let later = now + Duration::from_secs(wait);
            assert!(!server.look(true, later) && !server.is_due(later));
            assert_eq!(server.link, Link::Held);
        }
    }

    #[test]
    fn a_drop_is_tried_again_and_a_refused_login_is_not() {
        let (mut server, now) = (server(), Instant::now());
        server.dropped(&ended(DROP), now);
        assert!(!server.is_due(now) && server.is_due(now + Duration::from_secs(2)));
        // A try by itself that finds the network still down waits longer.
        let by_itself = || Some(Arc::new(Attempt { automatic: true, ..Attempt::default() }));
        server.attempt = by_itself();
        server.answered(Err(StartError::Ended(ended(DROP))), "build-box", now);
        assert!(!server.is_due(now + Duration::from_secs(2)));
        assert!(server.is_due(now + Duration::from_secs(4)));
        server.attempt = by_itself();
        server.answered(Err(StartError::Ended(ended(REFUSED))), "build-box", now);
        assert_eq!(server.link, Link::Failed(REFUSED.into()));
        assert!(!server.is_due(now + Duration::from_secs(3600)));
        // And the first try, by hand, says at once why it failed.
        server.attempt = Some(Arc::default());
        server.answered(Err(StartError::Ended(ended(DROP))), "build-box", now);
        assert_eq!(server.link, Link::Failed(DROP.into()));
    }

    /// Only a try by hand may ask. One that finds nobody to ask says so; one the user cancelled is no
    /// failure.
    #[test]
    fn a_question_without_an_answer_ends_the_try() {
        let user = |answer: Option<&'static str>| -> Option<Prompter> {
            Some(Arc::new(move |_: &str, _: &str| answer.map(str::to_owned)))
        };
        let cases = [
            (None, None, Link::Failed(LOGIN_NEEDED.into())),
            (user(None), None, Link::Off),
            (user(Some("yes")), Some("yes"), Link::Failed(REFUSED.into())),
        ];
        for (by_hand, answer, link) in cases {
            let mut server = server();
            let automatic = by_hand.is_none();
            let attempt = Arc::new(Attempt { automatic, ..Attempt::default() });
            let ask = attempt.prompter(by_hand);
            assert_eq!(ask("Touch your key", "none"), answer.map(str::to_owned));
            assert!(!attempt.stop.load(Ordering::SeqCst), "a notice needs no answer");
            assert_eq!(ask("Password:", "").as_deref(), answer);
            assert_eq!(attempt.stop.load(Ordering::SeqCst), answer.is_none());
            server.attempt = Some(attempt);
            server.answered(Err(StartError::Ended(ended(REFUSED))), "build-box", Instant::now());
            assert_eq!(server.link, link);
        }
    }

    /// The files ask as the connection does, and whoever waits for them hears of every end.
    #[test]
    fn the_files_of_a_server_say_why_they_are_out_of_reach() {
        let user = |answer: Option<&'static str>| -> Option<Prompter> {
            Some(Arc::new(move |_: &str, _: &str| answer.map(str::to_owned)))
        };
        let cases = [
            (None, Some(LOGIN_NEEDED)),
            (user(None), Some(NOT_CONNECTED)),
            (user(Some("yes")), Some(REFUSED)),
        ];
        let mut server = server();
        for (by_hand, says) in cases {
            let attempt = Arc::new(Attempt { automatic: by_hand.is_none(), ..Attempt::default() });
            attempt.prompter(by_hand)("Password:", "");
            let (tell, told) = async_channel::bounded(1);
            server.files.waits.push(tell);
            server.files.opening = Some(attempt.clone());
            // One from before it says nothing.
            server.files.answered(&Arc::default(), Err("Old".into()));
            assert!(told.try_recv().is_err());
            server.files.answered(&attempt, Err(REFUSED.into()));
            assert_eq!(told.try_recv().unwrap().err().as_deref(), says);
        }
        let (tell, told) = async_channel::bounded(1);
        let attempt = Arc::new(Attempt::default());
        server.files.waits.push(tell);
        server.files.opening = Some(attempt.clone());
        server.end(Link::Held);
        assert!(attempt.stop.load(Ordering::SeqCst), "its ssh ends");
        assert_eq!(told.try_recv().unwrap().err().as_deref(), Some(NOT_CONNECTED));
    }

    #[test]
    fn what_nothing_needs_ends_after_a_minute() {
        let (mut server, now) = (server(), Instant::now());
        let at = |secs| now + Duration::from_secs(secs);
        server.link = Link::On;
        assert!(!server.look(false, at(0)) && !server.look(false, at(50)));
        // Something on it was opened again meanwhile.
        assert!(!server.look(true, at(55)));
        assert!(!server.look(false, at(60)) && !server.look(false, at(119)));
        assert!(server.look(false, at(120)));
        assert_eq!(server.link, Link::Off);
        // A line that says why there is none stays.
        server.link = Link::Failed("No".into());
        assert!(!server.look(false, at(9_000)));
    }

    /// A push, a commit's hooks or a new worktree were ended with the connection a minute after the
    /// user went to another project.
    #[test]
    fn a_step_the_user_left_alone_goes_on() {
        use trunkr_git::run::HOOKS;
        let (mut server, now) = (server(), Instant::now());
        let at = |secs| now + Duration::from_secs(secs);
        server.link = Link::On;
        assert!(!server.look(false, at(0)));
        let step = server.steps.begin(&Call::new(&["push"], "/srv/shop", &HOOKS));
        assert!(!server.look(false, at(120)));
        assert_eq!(server.link, Link::On);
        drop(step);
        assert!(!server.look(false, at(121)) && !server.look(false, at(180)));
        assert!(server.look(false, at(181)), "the minute begins with its end");
    }

    /// A key that waits for a touch blinked without a word, and each step waited for it anew.
    #[test]
    fn a_login_nobody_sees_ends_at_the_first_word() {
        let attempt = Arc::new(Attempt { automatic: true, unseen: true, ..Attempt::default() });
        let mut second = Second::Opening { attempt: attempt.clone(), slow: false };
        attempt.prompter(None)("Confirm user presence for key ED25519-SK", "none");
        assert!(attempt.stop.load(Ordering::SeqCst), "its ssh goes on waiting");
        second.answered(&attempt, Err(StartError::Stopped));
        assert!(matches!(second, Second::Never));
        // Where it takes its time without one, the next step does not wait for it too.
        let line = Line::default();
        let slow = Mutex::new(Second::Opening { attempt, slow: true });
        let Some(runner) = tempfile::tempdir().ok().and_then(|tmp| runner(tmp.path())) else {
            return;
        };
        *lock(&line) = Some(Arc::new(runner));
        let began = Instant::now();
        assert!(beside(&line, &slow, &|| false).is_none());
        assert!(began.elapsed() < SECOND_FOR / 2);
    }

    /// A real `sh` with the loop in it, where there is one: what ssh would lead to.
    fn runner(tmp: &std::path::Path) -> Option<Runner> {
        let bin = if cfg!(windows) {
            let out = std::process::Command::new("git").arg("--exec-path").output().ok()?;
            let core = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            core.ancestors().nth(3)?.join("usr").join("bin")
        } else {
            "/bin".into()
        };
        let sh = bin.join(if cfg!(windows) { "sh.exe" } else { "sh" });
        if !sh.is_file() {
            return None;
        }
        let mut path = vec![bin];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let env = vec![
            ("PATH".to_owned(), std::env::join_paths(path).unwrap().into_string().unwrap()),
            ("TMPDIR".to_owned(), tmp.to_str().unwrap().to_owned()),
        ];
        let mut command = std::process::Command::new(sh);
        command.args(["-c", &loop_command()]).envs(env);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        Some(Runner::start(command.spawn().unwrap(), &AtomicBool::new(false)).unwrap())
    }

    /// A push in one project took the one line of the server for minutes, and every read of another
    /// project waited behind it.
    #[test]
    fn a_long_step_leaves_the_line_free_for_the_others() {
        use trunkr_git::run::{HOOKS, LOCAL};
        let tmp = tempfile::tempdir().unwrap();
        let (Some(first), Some(second)) = (runner(tmp.path()), runner(tmp.path())) else { return };
        let server = server();
        *lock(&server.line) = Some(Arc::new(first));
        let run = Arc::new(run_over(&server.line, &server.second, &server.steps, Program::Git));
        let watch = Watch::default();
        let push = thread::spawn({
            let (run, watch) = (run.clone(), watch.clone());
            move || {
                let args = ["-c", "alias.w=!exec sleep 60", "w"];
                run(&Call { watch: Some(&watch), ..Call::new(&args, "/", &HOOKS) })
            }
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !matches!(*lock(&server.second), Second::Wanted) {
            assert!(Instant::now() < until, "nothing asks for a second connection");
            thread::sleep(Duration::from_millis(10));
        }
        *lock(&server.second) = Second::On(Arc::new(second));
        thread::sleep(Duration::from_millis(300));
        let began = Instant::now();
        let version = run(&Call::new(&["--version"], "/", &LOCAL)).unwrap();
        assert!(version.stdout.starts_with("git version"));
        // Staging takes as long as it takes, but it does not wait for a push elsewhere.
        assert!(run(&Call::new(&["add", "-A"], "/", &HOOKS)).is_ok());
        assert!(began.elapsed() < Duration::from_secs(20) && !push.is_finished());
        // Any other one does, and can say for what.
        let waits = Watch::default();
        let commit = thread::spawn({
            let (run, waits) = (run.clone(), waits.clone());
            move || run(&Call { watch: Some(&waits), ..Call::new(&["commit"], "/usr", &HOOKS) })
        });
        let until = Instant::now() + Duration::from_secs(5);
        while server.steps.waits_for("/usr") != Some(("another step", "/".into())) {
            assert!(Instant::now() < until, "it does not say what it waits for");
            thread::sleep(Duration::from_millis(10));
        }
        waits.cancel();
        assert_eq!(commit.join().unwrap(), Err(Failed::Cancelled));
        watch.cancel();
        assert_eq!(push.join().unwrap(), Err(Failed::Cancelled));
        assert!(!server.steps.any());
        // Without one that comes up by itself, the first line takes it.
        *lock(&server.second) = Second::Never;
        assert!(run(&Call::new(&["--version"], "/", &HOOKS)).is_ok());
    }

    /// The first connection dropped alone, and the app's own next try ended the second one with the
    /// push on it.
    #[test]
    fn another_try_leaves_a_step_on_the_second_connection_alone() {
        use trunkr_git::run::HOOKS;
        let tmp = tempfile::tempdir().unwrap();
        let Some(second) = runner(tmp.path()).map(Arc::new) else { return };
        let answers = || {
            let out = second.run(&Request {
                program: Program::Git,
                args: &["--version"],
                folder: "/",
                env: &[],
                stdin: None,
                limit: LONG,
                max_out: 1000,
                tail: false,
                cancelled: &|| false,
                begins: &|| {},
            });
            out.is_ok()
        };
        let (mut server, now) = (server(), Instant::now());
        server.dropped(&ended(DROP), now);
        *lock(&server.second) = Second::On(second.clone());
        let step = server.steps.begin(&Call::new(&["push"], "/srv/shop", &HOOKS));
        server.end_for_another(Link::Connecting);
        server.end_for_another(Link::Failed("No".into()));
        assert!(answers(), "the push is cut off");
        // Once it is over and nothing needs the server, it goes, whatever became of the try.
        drop(step);
        assert!(!server.look(false, now) && answers());
        assert!(!server.look(false, now + IDLE) && !answers());
        assert_eq!(server.link, Link::Failed("No".into()));
        // A login that failed once gets its chance again, step or not.
        let _step = server.steps.begin(&Call::new(&["push"], "/srv/shop", &HOOKS));
        *lock(&server.second) = Second::Never;
        server.end_for_another(Link::Connecting);
        assert!(matches!(*lock(&server.second), Second::Off));
    }

    /// However a profile spells where it leads: also as an address, whose `//` no key can have.
    #[test]
    fn a_repository_is_trusted_where_ssh_logs_in() {
        let list = ServerTrust::open(None);
        let on = |profile: Value| list.on(&login_of(&profile));
        let plain = json!({"host": "build.example", "user": "me", "port": 2222});
        assert_eq!(
            login_of(&plain),
            profile_destination(&plain),
            "what is trusted already stays so"
        );
        assert!(on(json!({"host": "ssh://me@build.example:2222"})).trust("/srv/app"));
        assert!(on(plain).is_trusted("/srv/app"));
        assert!(!on(json!({"host": "ssh://me@other.example:2222"})).is_trusted("/srv/app"));
        let odd = json!({"host": "ssh://a%2Fb@build.example"});
        assert!(on(odd.clone()).trust("/srv/app") && on(odd).is_trusted("/srv/app"));
    }

    #[test]
    fn git_without_a_connection_says_that_it_is_lost() {
        let answer = server().git.resolve_root("/srv/app");
        assert_eq!(answer, Err(trunkr_git::service::NoRoot::Unknown));
    }
}
