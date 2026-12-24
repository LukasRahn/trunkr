//! A running mod (#941): its engine on a thread of its own, the events it gets (the agents and
//! the workspace at most every 250 ms, its timers, clicks, results), a budget of time per second,
//! and every call it makes judged by its rights. The app only sends [`In`] and reads [`Out`].
//! One watch outside the mods' threads switches off a mod whose call runs on where the engine
//! cannot end it ([`GRACE`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use url::Url;

use crate::engine::{Calls, Deadline, Fault, HOST_ALLOWANCE, Instance, LATE, Limits};
use crate::folder::{self, ModFiles};
use crate::io::{self, FetchRequest, Kids};
use crate::manifest::Places;
use crate::rights::Rights;
use crate::store::{self, Sets, Store};
use crate::view::{Node, find_images, parse_view};

/// The agents and the workspace reach a mod at most this often.
pub const COALESCE: Duration = Duration::from_millis(250);
/// The shortest `every`.
pub const MIN_EVERY: Duration = Duration::from_secs(1);
/// The time a mod may use per second, in microseconds: one call's, a tenth of a core.
pub const PER_SECOND: u64 = Limits::DEFAULT.call;
/// How long a call may run past its end before the watch switches its mod off: a builtin of
/// QuickJS that loops natively is never interrupted, and its thread runs on until the app ends.
pub const GRACE: Duration = Duration::from_secs(2);
// What the watch gives up on, the engine calls too long as well once it returns.
const _: () = assert!(LATE.as_millis() < GRACE.as_millis());
/// How often the watch looks.
const WATCH_EVERY: Duration = Duration::from_millis(250);
/// A mod's thread's stack: room beyond QuickJS's own limit (`engine::STACK_LIMIT`).
const STACK: usize = 4 << 20;
const SECOND: Duration = Duration::from_secs(1);
const MAX_FETCHES: usize = 4;
const MAX_RUNS: usize = 2;
/// Calls whose results a mod may wait for at once: each holds up to 2 MB in Manifold.
const MAX_WAITING: usize = 16;
const MAX_TIMERS: usize = 1000;
const LOG_LINES: usize = 50;
const LOG_LINE: usize = 500;

/// Where a mod's command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Workdir {
    /// No workspace folder: the home folder.
    Home,
    Folder(PathBuf),
    /// The folder is a repository the user has not trusted (#271): nothing runs.
    Untrusted,
}

/// What a mod starts with.
pub struct RunSpec {
    pub id: String,
    pub files: ModFiles,
    pub main: String,
    pub rights: Rights,
    pub places: Places,
    /// `<data>/mod-data/<id>.json`.
    pub store: PathBuf,
    pub workdir: Workdir,
    /// Manifold's own variables, which a command does not get.
    pub env_drop: Vec<String>,
    /// What the place it is drawn in tells it (#1022), as `manifold.props()` gives it: a pane
    /// header's copy has `{"pane": {...}}`; `null` for the mod itself.
    pub props: Value,
    /// What `manifold.actions()` gives from the first line on, until `In::Actions`.
    pub actions: Value,
}

/// What the app tells a running mod.
#[derive(Debug)]
pub enum In {
    /// Every agent, as `manifold.agents()` gives them.
    Agents(Value),
    /// The active tab, as `manifold.workspace()` gives it.
    Workspace(Value),
    /// Every action as `manifold.actions()` gives them: `[{ name, label, shortcut }]`.
    Actions(Value),
    /// A click on the button of this id.
    Click(u32),
    /// What `manifold.props()` gives now (#1022): its pane changed.
    Props(Value),
    /// A link clicked in a terminal (#1023), asked as `ask`: the mod's `link` handlers say
    /// whether one of them handled it, as [`Out::Do`] `{"op": "link", "ask", "handled"}`.
    Link {
        ask: u64,
        url: String,
    },
    /// Manifold's data a part reads (#1027), by its name: `smokeChecks` for
    /// `manifold.smokeChecks()` and its event.
    Part(&'static str, Value),
    /// A click on a canvas's shape (#1056): its `onClick` and what it is handed.
    ClickAt(u32, Value),
    Workdir(Workdir),
    Stop,
}

/// What a running mod tells the app, each with its `RunSpec`'s id.
#[derive(Debug)]
pub enum Out {
    Show(String, Node),
    /// Its last 50 log lines.
    Log(String, String),
    /// It ended with this line.
    Off(String, String),
    /// An address to open in the system's browser, allowed already.
    Open(String, Url),
    /// Something for the window to do (#1023), as checked here: open a mod as a dialog, a
    /// popup or a window (`overlay`), close the one this copy shows in (`close`), act on the
    /// terminal (`terminal`) or a notification (`notice`) it was opened for, answer a link
    /// (`link`).
    Do(String, Value),
    /// An action of Manifold's a click asked for (#1027): its name in [`ACTS`] and what it
    /// acts on, for the app to check and do.
    Act(String, &'static str, Value),
    /// An action to run as its key would, one `manifold.actions()` names (#1053): what
    /// `manifold.act(name)` asked for on a click.
    Action(String, String),
}

/// What an overlay of another mod opens as (#1023).
pub const OVERLAYS: [&str; 3] = ["dialog", "popup", "window"];
/// What a mod does to the terminal it was opened for (#1023).
pub const TERMINAL_ACTS: [&str; 3] = ["copy", "paste", "type"];
/// What a mod does to a notification (#1023).
pub const NOTICE_ACTS: [&str; 2] = ["open", "dismiss"];
/// The most bytes of text a mod types into a terminal at once.
pub const MAX_TYPED: usize = 4096;
/// The actions a mod's click may ask for.
pub const ACTS: [&str; 8] = [
    "smoke.works",
    "smoke.fails",
    "smoke.reopen",
    "smoke.remove",
    "smoke.clearDone",
    "prompts.use",
    "forwards.switch",
    "forwards.edit",
];

/// A mod on its thread; dropping it ends the mod and its commands.
pub struct Runner {
    tx: Sender<Msg>,
    kids: Arc<Kids>,
    /// Its place in the watch: gone with it.
    _watched: Arc<()>,
}

impl Runner {
    pub fn spawn(spec: RunSpec, out: Sender<Out>) -> Runner {
        let (tx, rx) = mpsc::channel();
        let kids = Arc::new(Kids::default());
        let (deadline, given_up) = (Deadline::default(), GivenUp::default());
        let watched = watch(spec.id.clone(), deadline.clone(), given_up.clone(), out.clone());
        let (id, done, owned, gone) = (spec.id.clone(), tx.clone(), kids.clone(), out.clone());
        let (name, said) = (id.clone(), out.clone());
        let thread =
            thread::Builder::new().name(format!("mod {id}")).stack_size(STACK).spawn(move || {
                let mod_loop = std::panic::AssertUnwindSafe(|| {
                    let limits = Limits::DEFAULT;
                    let watched = (deadline, given_up);
                    let core = Core::start(spec, out, done, owned, limits, PER_SECOND, watched);
                    run(core, rx)
                });
                // A fault of Manifold's own still says the mod is off, never leaves it hanging.
                if std::panic::catch_unwind(mod_loop).is_err() {
                    let _ = said.send(Out::Off(name, "stopped: a fault in Manifold".into()));
                }
            });
        if let Err(e) = thread {
            let _ = gone.send(Out::Off(id, format!("did not start: {e}")));
        }
        Runner { tx, kids, _watched: watched }
    }

    pub fn send(&self, msg: In) {
        let _ = self.tx.send(Msg::In(msg));
    }

    #[cfg(test)]
    fn pids(&self) -> Vec<u32> {
        self.kids.pids()
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        // The thread ends at its next turn: within one call's time, or with the app for a call
        // the watch gave up on.
        let _ = self.tx.send(Msg::In(In::Stop));
        self.kids.stop();
    }
}

/// How long [`try_start`] waits: the longest a start may take, and the watch's grace.
const TRY_WAIT: Duration = Duration::from_micros(Limits::DEFAULT.start)
    .saturating_add(HOST_ALLOWANCE)
    .saturating_add(GRACE);

/// The code (its hash) [`try_start`] gave up on and whose thread still runs.
static STUCK: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// `spec` started once apart from any runner (#1025), on a thread of its own with a runner's
/// stack: the view it showed at its start, if any, or why it does not start. Its calls are judged
/// as a runner's are, but nothing is done: no job starts, no file is read, and what it sets in
/// the mod's store only it reads back. Waits at most [`TRY_WAIT`]; a start that has not returned
/// by then took too long, and its thread runs on until the app ends. The same code is not tried
/// again meanwhile, so no further thread hangs on it.
pub fn try_start(spec: RunSpec) -> Result<Option<Node>, Fault> {
    let stuck = || STUCK.lock().unwrap_or_else(PoisonError::into_inner);
    let code = folder::hash(&spec.files);
    if stuck().contains(&code) {
        return Err(Fault::TooLong);
    }
    let (tx, rx) = mpsc::channel();
    let own = code.clone();
    let started =
        thread::Builder::new().name("mod check".into()).stack_size(STACK).spawn(move || {
            let (files, main) = (spec.files.clone(), spec.main.clone());
            let (out, done) = (mpsc::channel().0, mpsc::channel().0);
            let mut state = State::new(spec, out, done, Arc::default(), Instant::now());
            state.dry = true;
            let state = Arc::new(Mutex::new(state));
            let calls = Box::new(ModCalls(state.clone()));
            let instance = Instance::start(&files, &main, calls, Limits::DEFAULT);
            let showed = state.lock().unwrap_or_else(PoisonError::into_inner).shown.clone();
            let said = instance.map(|_| showed);
            // Said and no longer stuck in one step: whoever waits sees both or neither.
            let mut stuck = stuck();
            let _ = tx.send(said);
            stuck.remove(&own);
        });
    if let Err(e) = started {
        return Err(Fault::Broken(format!("did not start: {e}")));
    }
    match rx.recv_timeout(TRY_WAIT) {
        Ok(said) => said,
        Err(RecvTimeoutError::Disconnected) => Err(Fault::Broken("a fault in Manifold".into())),
        Err(RecvTimeoutError::Timeout) => {
            let mut stuck = stuck();
            rx.try_recv().unwrap_or_else(|_| {
                stuck.insert(code);
                Err(Fault::TooLong)
            })
        }
    }
}

/// Whether the watch gave up on a runner: it changes the store no more, which the mod's other
/// instances go on with. The runner holds the lock while it writes, so the watch never gives up
/// in the middle of a write.
type GivenUp = Arc<Mutex<bool>>;

/// A running mod as the watch sees it.
struct Watched {
    id: String,
    deadline: Deadline,
    given_up: GivenUp,
    out: Sender<Out>,
    /// Its runner: once that is dropped, the mod is no longer watched.
    runner: Weak<()>,
}

/// The mods the watch looks at, and the signal that there is one.
type WatchList = (Mutex<Vec<Watched>>, Condvar);

fn watch_list() -> &'static WatchList {
    static LIST: OnceLock<WatchList> = OnceLock::new();
    LIST.get_or_init(|| {
        // The watch itself: one thread for every mod, asleep while none runs. Should it not
        // start, a mod stuck in a builtin stays on, as it would without the watch.
        let _ = thread::Builder::new().name("mods watch".into()).spawn(|| {
            let (list, signal) = watch_list();
            loop {
                {
                    let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
                    while list.is_empty() {
                        list = signal.wait(list).unwrap_or_else(PoisonError::into_inner);
                    }
                    look(&mut list, Instant::now());
                }
                thread::sleep(WATCH_EVERY);
            }
        });
        (Mutex::new(Vec::new()), Condvar::new())
    })
}

/// One look of the watch at `now`: a mod whose runner is gone is no longer watched, and one
/// whose call runs [`GRACE`] past its end is off: what its thread says later is not heard.
fn look(list: &mut Vec<Watched>, now: Instant) {
    list.retain(|w| {
        if w.runner.strong_count() == 0 {
            return false;
        }
        // A runner that writes its store is between calls; the watch does not wait for its disk.
        let mut given_up = match w.given_up.try_lock() {
            Ok(given_up) => given_up,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return true,
        };
        let late = w.deadline.get().is_some_and(|end| now >= end + GRACE);
        if late {
            *given_up = true;
            let _ = w.out.send(Out::Off(w.id.clone(), Fault::TooLong.to_string()));
        }
        !late
    });
}

/// Mod `id`'s calls watched through `deadline`; one it gives up on is told through `given_up`,
/// and what says it is off goes to `out`. Watched while the returned token lives.
fn watch(id: String, deadline: Deadline, given_up: GivenUp, out: Sender<Out>) -> Arc<()> {
    let token = Arc::new(());
    let (list, signal) = watch_list();
    let runner = Arc::downgrade(&token);
    let watched = Watched { id, deadline, given_up, out, runner };
    list.lock().unwrap_or_else(PoisonError::into_inner).push(watched);
    signal.notify_one();
    token
}

fn run(mut core: Core, rx: Receiver<Msg>) {
    loop {
        // What came in first, so a Stop does not wait behind the events that are due.
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg, Msg::In(In::Stop)) {
                return;
            }
            core.take(msg, Instant::now());
        }
        let wake = core.step(Instant::now());
        if core.instance.is_none() {
            return;
        }
        let msg = match wake {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(msg) => msg,
                Err(_) => return,
            },
        };
        if matches!(msg, Msg::In(In::Stop)) {
            return;
        }
        core.take(msg, Instant::now());
    }
}

enum Msg {
    In(In),
    Done { id: u64, kind: Kind, result: Result<Value, String> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fetch,
    Run,
}

type Work = Box<dyn FnOnce() -> Result<Value, String> + Send>;

struct Job {
    id: u64,
    kind: Kind,
    work: Work,
}

struct Timer {
    due: Instant,
    every: Option<Duration>,
}

/// What the mod's calls read and change; shared by the engine's [`Calls`] and the loop.
struct State {
    /// The mod's files: what its images are drawn from.
    files: ModFiles,
    rights: Rights,
    places: Places,
    store_path: PathBuf,
    /// The mod's store, opened at its first use: the one every instance of the mod has.
    store: Option<Arc<Store>>,
    /// What the call in progress set: put into the store and written once at its end, never per
    /// `set`.
    sets: Sets,
    workdir: Workdir,
    env_drop: Arc<Vec<String>>,
    agents: Value,
    workspace: Value,
    props: Value,
    parts: BTreeMap<&'static str, Value>,
    actions: Value,
    /// The time of the call in progress.
    now: Instant,
    timers: BTreeMap<u64, Timer>,
    /// Events to hand over as soon as the budget allows: clicks and results.
    ready: VecDeque<Value>,
    clicking: bool,
    opened: bool,
    /// An action went out in this click, a part's or a key's: one per click, as `open`, so a
    /// double close is still two clicks.
    acted: bool,
    shown: Option<Node>,
    log: VecDeque<String>,
    log_changed: bool,
    id: String,
    out: Sender<Out>,
    jobs: VecDeque<Job>,
    fetches: usize,
    runs: usize,
    done: Sender<Msg>,
    kids: Arc<Kids>,
    /// [`try_start`]'s: a call is judged and nothing of it done.
    dry: bool,
}

struct ModCalls(Arc<Mutex<State>>);

impl Calls for ModCalls {
    fn call(&mut self, request: Value) -> Option<Value> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Some(match state.call(&request) {
            Ok(value) => json!({ "ok": value }),
            Err(error) => json!({ "error": error }),
        })
    }
}

fn result_event(id: u64, result: Result<Value, String>) -> Value {
    match result {
        Ok(value) => json!({ "kind": "result", "id": id, "ok": value }),
        Err(error) => json!({ "kind": "result", "id": id, "error": error }),
    }
}

impl State {
    fn new(
        spec: RunSpec,
        out: Sender<Out>,
        done: Sender<Msg>,
        kids: Arc<Kids>,
        now: Instant,
    ) -> State {
        State {
            files: spec.files.clone(),
            rights: spec.rights,
            places: spec.places,
            store_path: spec.store,
            store: None,
            sets: Sets::default(),
            workdir: spec.workdir,
            env_drop: Arc::new(spec.env_drop),
            agents: Value::Array(Vec::new()),
            workspace: Value::Null,
            props: spec.props,
            parts: BTreeMap::new(),
            actions: spec.actions,
            now,
            timers: BTreeMap::new(),
            ready: VecDeque::new(),
            clicking: false,
            opened: false,
            acted: false,
            shown: None,
            log: VecDeque::new(),
            log_changed: false,
            id: spec.id,
            out,
            jobs: VecDeque::new(),
            fetches: 0,
            runs: 0,
            done,
            kids,
            dry: false,
        }
    }

    fn call(&mut self, r: &Value) -> Result<Value, String> {
        let text = |key: &str| r[key].as_str().unwrap_or_default().to_owned();
        let id = || r["id"].as_u64().ok_or_else(|| "a call without its id".to_string());
        match r["op"].as_str().unwrap_or_default() {
            "log" => {
                self.note(match r["level"].as_str() {
                    Some("warn") => format!("warning: {}", text("text")),
                    Some("error") => format!("error: {}", text("text")),
                    _ => text("text"),
                });
                Ok(Value::Null)
            }
            "show" => {
                let mut node = parse_view(&r["view"]).map_err(|e| format!("manifold.show: {e}"))?;
                let files = |path: &str| self.files.files.get(path).map(|t| Arc::from(t.as_str()));
                find_images(&mut node, &files).map_err(|e| format!("manifold.show: {e}"))?;
                self.shown = Some(node);
                Ok(Value::Null)
            }
            "agents" => Ok(self.agents.clone()),
            "workspace" => Ok(self.workspace.clone()),
            "props" => Ok(self.props.clone()),
            "part" => Ok(self.parts.get(text("name").as_str()).cloned().unwrap_or(Value::Null)),
            "act" => {
                let name = text("act");
                let Some(act) = ACTS.iter().find(|a| **a == name) else {
                    return Err(format!("{name} is no action of manifold"));
                };
                if !self.clicking {
                    return Err(format!("NotAllowed: {act} works only on a click"));
                }
                if self.acted {
                    return Err(format!("NotAllowed: one action per click, {act} was the second"));
                }
                self.acted = true;
                let _ = self.out.send(Out::Act(self.id.clone(), act, r["args"].clone()));
                Ok(Value::Null)
            }
            "actions" => Ok(self.actions.clone()),
            // `manifold.act(name)` (#1053): a key's action, on a click only and sharing `acted`
            // with a part's, so a click still sends one action at most.
            "action" => {
                // shortcut: only on a click, as `open`; a key (#1054) may allow it too.
                if !self.clicking {
                    return Err("NotAllowed: manifold.act works only on a click".into());
                }
                let name = text("name");
                let known = self.actions.as_array().into_iter().flatten();
                if !known.clone().any(|a| a["name"] == name.as_str()) {
                    return Err(format!("manifold.act: there is no action \"{name}\""));
                }
                if self.acted {
                    return Err(format!("NotAllowed: one action per click, {name} was the second"));
                }
                self.acted = true;
                let _ = self.out.send(Out::Action(self.id.clone(), name));
                Ok(Value::Null)
            }
            "timer" => {
                // A year at most: an Instant that far on would overflow.
                let ms = r["ms"].as_f64().unwrap_or(0.0).clamp(0.0, 365.0 * 86_400_000.0);
                let wait = Duration::from_millis(ms as u64);
                let every = (r["every"] == true).then(|| wait.max(MIN_EVERY));
                let due = self.now + every.unwrap_or(wait);
                let id = id()?;
                if self.timers.len() >= MAX_TIMERS && !self.timers.contains_key(&id) {
                    return Err("Busy: a mod has at most 1000 timers".into());
                }
                self.timers.insert(id, Timer { due, every });
                Ok(Value::Null)
            }
            "cancel" => {
                self.timers.remove(&id()?);
                Ok(Value::Null)
            }
            "store.get" => {
                let store = self.store();
                Ok(store.get(&self.sets, &text("key")).unwrap_or(Value::Null))
            }
            "store.set" => {
                let value = r.get("value").filter(|v| !v.is_null()).cloned();
                let store = self.store();
                store.set(&mut self.sets, text("key"), value)?;
                Ok(Value::Null)
            }
            "open" => {
                if !self.clicking {
                    return Err("NotAllowed: manifold.open works only on a click".into());
                }
                if self.opened {
                    return Err("NotAllowed: manifold.open works once per click".into());
                }
                let url = self.rights.url(&text("url")).map_err(|e| e.to_string())?;
                self.opened = true;
                let _ = self.out.send(Out::Open(self.id.clone(), url));
                Ok(Value::Null)
            }
            "fetch" => {
                self.room()?;
                let url = self.rights.url(&text("url")).map_err(|e| e.to_string())?;
                let headers = r["headers"].as_object().into_iter().flatten();
                let headers =
                    headers.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())));
                let request = FetchRequest {
                    method: text("method"),
                    headers: headers.collect(),
                    body: r["body"].as_str().map(str::to_owned),
                };
                let rights = self.rights.clone();
                let work = move || io::fetch(&rights, url.as_str(), &request);
                self.queue(Job { id: id()?, kind: Kind::Fetch, work: Box::new(work) });
                Ok(Value::Null)
            }
            "run" => {
                self.room()?;
                let args = r["args"].as_array().into_iter().flatten();
                let args: Vec<String> =
                    args.filter_map(|a| a.as_str().map(str::to_owned)).collect();
                let path =
                    self.rights.command(&text("program"), &args).map_err(|e| e.to_string())?;
                let cwd = match &self.workdir {
                    Workdir::Home => self.places.home.clone(),
                    Workdir::Folder(folder) => folder.clone(),
                    Workdir::Untrusted => {
                        return Err("NotAllowed: the workspace's folder is not trusted".into());
                    }
                };
                let (kids, env_drop) = (self.kids.clone(), self.env_drop.clone());
                let work = move || io::run(&path, &args, &cwd, &env_drop, &kids);
                self.queue(Job { id: id()?, kind: Kind::Run, work: Box::new(work) });
                Ok(Value::Null)
            }
            op @ ("files.read" | "files.list" | "files.write") => {
                self.room()?;
                let write = op == "files.write";
                let path = self.rights.path(&text("path"), write, &self.places);
                let path = path.map_err(|e| e.to_string())?;
                let result = match op {
                    // Never handed over: a try ends with the start.
                    _ if self.dry => Ok(Value::Null),
                    "files.read" => io::read_file(&path),
                    "files.list" => io::list(&path),
                    _ => io::write_file(&path, &text("text")),
                };
                self.ready.push_back(result_event(id()?, result));
                Ok(Value::Null)
            }
            "overlay" => {
                let shape = text("as");
                if !OVERLAYS.contains(&shape.as_str()) {
                    return Err(format!("\"{shape}\" is not a dialog, a popup or a window"));
                }
                let target = text("mod");
                let named = (1..=64).contains(&target.len())
                    && target.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                if !named {
                    return Err(format!("\"{target}\" is not a mod's id"));
                }
                let props = r.get("props").cloned().unwrap_or(Value::Null);
                let terminal = r["terminal"] == true && shape == "window";
                // `click`: the user asked for it. The window ends a row of copies that open one
                // another by themselves.
                self.say(json!({ "op": "overlay", "as": shape, "mod": target, "props": props,
                    "terminal": terminal, "click": self.clicking }));
                Ok(Value::Null)
            }
            "close" => {
                self.say(json!({ "op": "close" }));
                Ok(Value::Null)
            }
            "terminal" => {
                let act = text("act");
                if !TERMINAL_ACTS.contains(&act.as_str()) {
                    return Err(format!("manifold.terminal has no \"{act}\""));
                }
                let typed = text("text");
                if typed.len() > MAX_TYPED {
                    return Err("manifold.terminal.type takes at most 4096 bytes".into());
                }
                // Text only, never an Enter or another control key: what it types waits for the
                // user's own Enter.
                if typed.chars().any(char::is_control) {
                    return Err("manifold.terminal.type takes no Enter or control keys".into());
                }
                self.say(json!({ "op": "terminal", "act": act, "text": typed }));
                Ok(Value::Null)
            }
            "notice" => {
                let act = text("act");
                if !NOTICE_ACTS.contains(&act.as_str()) {
                    return Err(format!("manifold.notice has no \"{act}\""));
                }
                let id = r["notice"].as_str().filter(|id| (1..=512).contains(&id.len()));
                let id = id.ok_or("a notification's id is its props' `id`")?;
                self.say(json!({ "op": "notice", "act": act, "notice": id }));
                Ok(Value::Null)
            }
            "pane" => {
                // Only on the user's click: a mod moving the keys to another pane while the
                // user types would send their keys there.
                if !self.clicking {
                    return Err("NotAllowed: manifold.showPane works only on a click".into());
                }
                // A leaf's id, as `manifold.activity()` names it (#1064).
                let leaf = r["leaf"].as_str().filter(|l| (1..=64).contains(&l.len()));
                let leaf = leaf.ok_or("manifold.showPane takes a pane's id")?;
                self.say(json!({ "op": "pane", "leaf": leaf }));
                Ok(Value::Null)
            }
            "link" => {
                let ask = r["ask"].as_u64().ok_or("a link's answer without its ask")?;
                self.say(json!({ "op": "link", "ask": ask, "handled": r["handled"] == true }));
                Ok(Value::Null)
            }
            op => Err(format!("{op} is no call of manifold")),
        }
    }

    /// Tells the app to do something (#1023).
    fn say(&self, what: Value) {
        let _ = self.out.send(Out::Do(self.id.clone(), what));
    }

    fn store(&mut self) -> Arc<Store> {
        self.store.get_or_insert_with(|| store::open(&self.store_path)).clone()
    }

    /// A line of the mod's log; the last [`LOG_LINES`] are kept.
    fn note(&mut self, line: String) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line.chars().take(LOG_LINE).collect());
        self.log_changed = true;
    }

    /// Fails a call that would hold one more result while [`MAX_WAITING`] wait already.
    fn room(&self) -> Result<(), String> {
        let waiting = self.ready.len() + self.jobs.len() + self.fetches + self.runs;
        if waiting < MAX_WAITING {
            Ok(())
        } else {
            Err("Busy: 16 calls wait for their results".into())
        }
    }

    fn queue(&mut self, job: Job) {
        self.jobs.push_back(job);
        if !self.dry {
            self.start_jobs();
        }
    }

    /// Starts what waits, up to 4 fetches and 2 commands at a time.
    fn start_jobs(&mut self) {
        let mut i = 0;
        while i < self.jobs.len() {
            let (running, most) = match self.jobs[i].kind {
                Kind::Fetch => (&mut self.fetches, MAX_FETCHES),
                Kind::Run => (&mut self.runs, MAX_RUNS),
            };
            if *running == most {
                i += 1;
                continue;
            }
            *running += 1;
            let Some(job) = self.jobs.remove(i) else { break };
            let (id, kind, done) = (job.id, job.kind, self.done.clone());
            let started = thread::Builder::new().name("mod io".into()).spawn(move || {
                let result = (job.work)();
                let _ = done.send(Msg::Done { id, kind, result });
            });
            if let Err(e) = started {
                self.finished(kind);
                self.ready.push_back(result_event(id, Err(format!("did not start: {e}"))));
            }
        }
    }

    fn finished(&mut self, kind: Kind) {
        match kind {
            Kind::Fetch => self.fetches -= 1,
            Kind::Run => self.runs -= 1,
        }
    }
}

/// The mod's loop without its thread, its time handed in: what the tests drive.
struct Core {
    id: String,
    instance: Option<Instance>,
    state: Arc<Mutex<State>>,
    given_up: GivenUp,
    out: Sender<Out>,
    per_second: u64,
    window: Instant,
    spent: u64,
    agents: Coalesced,
    workspace: Coalesced,
    parts: BTreeMap<&'static str, Coalesced>,
}

#[derive(Default)]
struct Coalesced {
    due: Option<Instant>,
    last: Option<Instant>,
}

impl Coalesced {
    fn changed(&mut self, now: Instant) {
        if self.due.is_none() {
            self.due = Some(self.last.map_or(now, |last| (last + COALESCE).max(now)));
        }
    }
}

impl Core {
    fn start(
        spec: RunSpec,
        out: Sender<Out>,
        done: Sender<Msg>,
        kids: Arc<Kids>,
        limits: Limits,
        per_second: u64,
        (deadline, given_up): (Deadline, GivenUp),
    ) -> Core {
        let now = Instant::now();
        let id = spec.id.clone();
        let (files, main) = (spec.files.clone(), spec.main.clone());
        let state = State::new(spec, out.clone(), done, kids, now);
        let state = Arc::new(Mutex::new(state));
        let mut core = Core {
            id,
            instance: None,
            state: state.clone(),
            given_up,
            out,
            per_second,
            window: now,
            spent: 0,
            agents: Coalesced::default(),
            workspace: Coalesced::default(),
            parts: BTreeMap::new(),
        };
        let calls = Box::new(ModCalls(state));
        let started = Instance::start_watched(&files, &main, calls, limits, deadline);
        if started.is_err() {
            let mut state = core.lock();
            if matches!(started, Err(Fault::TooLong)) {
                state.sets = Sets::default();
            }
            // A start that fails shows nothing: a view only comes from code that started (#1049).
            state.shown = None;
        }
        core.flush();
        match started {
            Ok(instance) => core.instance = Some(instance),
            Err(fault) => core.off(fault),
        }
        core
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&mut self, msg: Msg, now: Instant) {
        match msg {
            Msg::In(In::Agents(agents)) => {
                self.lock().agents = agents;
                self.agents.changed(now);
            }
            Msg::In(In::Workspace(workspace)) => {
                self.lock().workspace = workspace;
                self.workspace.changed(now);
            }
            Msg::In(In::Part(name, value)) => {
                self.lock().parts.insert(name, value);
                self.parts.entry(name).or_default().changed(now);
            }
            Msg::In(In::Actions(actions)) => self.lock().actions = actions,
            Msg::In(In::Click(id)) => {
                self.lock().ready.push_back(json!({ "kind": "click", "id": id }));
            }
            Msg::In(In::Props(props)) => {
                let mut state = self.lock();
                if state.props != props {
                    state.props = props;
                    state.ready.push_back(json!({ "kind": "props" }));
                }
            }
            Msg::In(In::Link { ask, url }) => {
                let event = json!({ "kind": "link", "ask": ask, "url": url });
                self.lock().ready.push_back(event);
            }
            Msg::In(In::ClickAt(id, data)) => {
                self.lock().ready.push_back(json!({ "kind": "click", "id": id, "data": data }));
            }
            Msg::In(In::Workdir(workdir)) => self.lock().workdir = workdir,
            Msg::In(In::Stop) => {}
            Msg::Done { id, kind, result } => {
                let mut state = self.lock();
                state.finished(kind);
                state.ready.push_back(result_event(id, result));
                state.start_jobs();
            }
        }
    }

    /// When the next event is due, if any.
    fn next_due(&self) -> Option<Instant> {
        let state = self.lock();
        let ready = (!state.ready.is_empty()).then_some(state.now);
        let timer = state.timers.values().map(|t| t.due).min();
        let parts = self.parts.values().filter_map(|c| c.due).min();
        [ready, self.agents.due, self.workspace.due, parts, timer].into_iter().flatten().min()
    }

    /// The first event due at `now`.
    fn take_due(&mut self, now: Instant) -> Option<Value> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(event) = state.ready.pop_front() {
            return Some(event);
        }
        let both = [("agents", &mut self.agents), ("workspace", &mut self.workspace)];
        let parts = self.parts.iter_mut().map(|(name, c)| (*name, c));
        for (kind, coalesced) in both.into_iter().chain(parts) {
            if coalesced.due.is_some_and(|due| due <= now) {
                *coalesced = Coalesced { due: None, last: Some(now) };
                return Some(json!({ "kind": kind }));
            }
        }
        let due = state.timers.iter().filter(|(_, t)| t.due <= now).min_by_key(|(_, t)| t.due);
        let id = *due?.0;
        let timer = state.timers.remove(&id)?;
        if let Some(every) = timer.every {
            state.timers.insert(id, Timer { due: now + every, every: Some(every) });
        }
        Some(json!({ "kind": "timer", "id": id }))
    }

    /// Hands over every event due at `now` while the budget lasts; when to step next.
    fn step(&mut self, now: Instant) -> Option<Instant> {
        loop {
            self.instance.as_ref()?;
            let due = self.next_due()?;
            if due > now {
                return Some(due);
            }
            if now >= self.window + SECOND {
                // What a call spent beyond a second's time (a large result's) is paid off in
                // the seconds after it.
                let passed = now.duration_since(self.window).as_secs();
                self.spent = self.spent.saturating_sub(passed.saturating_mul(self.per_second));
                self.window = now;
            }
            if self.spent >= self.per_second {
                return Some(self.window + SECOND);
            }
            let event = self.take_due(now)?;
            let click = event["kind"] == "click";
            {
                let mut state = self.lock();
                state.now = now;
                state.clicking = click;
                state.opened = false;
                state.acted = false;
            }
            let instance = self.instance.as_mut()?;
            let result = instance.event(&event);
            self.spent += instance.time_used();
            self.lock().clicking = false;
            if result == Err(Fault::TooLong) {
                // The watch may have said it is off long ago: what this call set goes nowhere.
                self.lock().sets = Sets::default();
            }
            if self.flush() {
                // A write of the store costs a quarter of a second's time: a mod that sets it
                // in every call writes at most about four times a second.
                self.spent += self.per_second / 4;
            }
            if let Err(fault) = result {
                self.off(fault);
                return None;
            }
        }
    }

    /// Writes a changed store, sends the last view and the log, once per call; whether it
    /// wrote the store. One the watch gave up on leaves nothing in it: the mod's other instances
    /// go on with the same store and would write it.
    fn flush(&mut self) -> bool {
        let (shown, log, wrote) = {
            // Held until the store is written: the watch gives up before it or not at all.
            let given_up = self.given_up.lock().unwrap_or_else(PoisonError::into_inner);
            let mut state = self.lock();
            let sets = std::mem::take(&mut state.sets);
            let wrote = !sets.is_empty() && !*given_up;
            if wrote {
                let store = state.store();
                if let Err(e) = store.commit(sets).and_then(|()| store.save()) {
                    state.note(format!("error: {e}"));
                }
            }
            let log = std::mem::take(&mut state.log_changed)
                .then(|| state.log.iter().map(String::as_str).collect::<Vec<_>>().join("\n"));
            (state.shown.take(), log, wrote)
        };
        if let Some(node) = shown {
            let _ = self.out.send(Out::Show(self.id.clone(), node));
        }
        if let Some(log) = log {
            let _ = self.out.send(Out::Log(self.id.clone(), log));
        }
        wrote
    }

    fn off(&mut self, fault: Fault) {
        self.instance = None;
        self.lock().kids.stop();
        let _ = self.out.send(Out::Off(self.id.clone(), fault.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::path::Path;

    use super::*;
    use crate::manifest::{Host, Needs};

    const WAIT: Duration = Duration::from_secs(20);

    fn spec(dir: &Path, main: &str, rights: Rights) -> RunSpec {
        let mut files = ModFiles::default();
        files.files.insert("main.js".into(), main.into());
        RunSpec {
            id: "test".into(),
            files,
            main: "main.js".into(),
            rights,
            places: Places { home: dir.to_path_buf(), refused: Vec::new() },
            store: dir.join("mod-data").join("test.json"),
            workdir: Workdir::Home,
            env_drop: Vec::new(),
            props: Value::Null,
            actions: json!([{ "name": "split-row", "label": "Split right", "shortcut": "Alt+D" }]),
        }
    }

    fn network(host: &str) -> Rights {
        Rights::Needs(Needs { network: vec![Host::parse(host).unwrap()], ..Needs::default() })
    }

    fn commands(lines: &[&[&str]]) -> Rights {
        let commands = lines.iter().map(|l| l.iter().map(|s| s.to_string()).collect()).collect();
        Rights::Needs(Needs { commands, ..Needs::default() })
    }

    /// A core driven by hand: its time is whatever the test hands in.
    fn by_hand(dir: &Path, main: &str, per_second: u64) -> (Core, Receiver<Out>, Instant) {
        let (out, shown) = mpsc::channel();
        let (done, _) = mpsc::channel();
        let kids = Arc::new(Kids::default());
        let spec = spec(dir, main, Rights::Base);
        let core =
            Core::start(spec, out, done, kids, Limits::DEFAULT, per_second, Default::default());
        let t0 = core.window;
        (core, shown, t0)
    }

    fn texts(out: &Receiver<Out>) -> Vec<String> {
        let text = |o| match o {
            Out::Show(_, Node::Text { text, .. }) => Some(text),
            _ => None,
        };
        out.try_iter().filter_map(text).collect()
    }

    /// The next text the mod shows, waiting at most 20 seconds.
    fn next_text(out: &Receiver<Out>) -> String {
        let end = Instant::now() + WAIT;
        while let Ok(o) = out.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if let Out::Show(_, Node::Text { text, .. }) = o {
                return text;
            }
        }
        panic!("the mod showed no text within 20 seconds");
    }

    /// #1025: a check tries code from any thread, also one of 512 KiB (macOS' pool threads): the
    /// try has a runner's stack, so a mod that calls itself without end is an error, not the end
    /// of the app.
    #[test]
    fn a_try_has_a_runners_stack() {
        let dir = tempfile::tempdir().unwrap();
        let spec = spec(dir.path(), "const f = (n) => f(n + 1) + 1;\nf(0);", Rights::All);
        let small = thread::Builder::new().stack_size(512 << 10).spawn(|| try_start(spec));
        let said = small.unwrap().join().unwrap();
        let Err(Fault::Thrown(line)) = said else { panic!("{said:?}") };
        assert!(line.starts_with("main.js:1: "), "{line}");
    }

    /// #1025: a start stuck in a builtin is given up on, and the same code starts no second
    /// thread that would hang as well.
    #[test]
    fn a_try_gives_up_on_a_start_stuck_in_a_builtin() {
        let dir = tempfile::tempdir().unwrap();
        let spec = || {
            let main = "Array.prototype.reverse.call({ length: 2 ** 53 - 1 });";
            spec(dir.path(), main, Rights::All)
        };
        let (tx, rx) = mpsc::channel();
        let first = spec();
        thread::spawn(move || tx.send(try_start(first)));
        let said = rx.recv_timeout(WAIT).expect("the try never ended");
        assert_eq!(said, Err(Fault::TooLong));
        let began = Instant::now();
        assert_eq!(try_start(spec()), Err(Fault::TooLong));
        assert!(began.elapsed() < TRY_WAIT / 2, "the stuck code was tried again");
    }

    /// #1025: a try refuses what a runner's start refuses, and does nothing of what it allows.
    #[test]
    fn a_try_judges_calls_as_a_start_does_and_does_none() {
        let dir = tempfile::tempdir().unwrap();
        let tried = |main: &str, workdir: Workdir| {
            try_start(RunSpec { workdir, ..spec(dir.path(), main, Rights::All) })
        };
        let refused = |main: &str, workdir: Workdir, why: &str| {
            let said = tried(main, workdir);
            let Err(Fault::Thrown(line)) = &said else { panic!("{main}: {said:?}") };
            assert!(line.contains(why), "{main}: {line}");
        };
        refused("manifold.open('https://example.com');", Workdir::Home, "NotAllowed");
        let big = "manifold.store.set('a', 'x'.repeat(300 * 1024));";
        refused(big, Workdir::Home, "more than 256 KB");
        // A program every machine has: the refusal must be the folder's, not a missing program's.
        let run =
            if cfg!(windows) { "manifold.run('whoami', []);" } else { "manifold.run('true', []);" };
        refused(run, Workdir::Untrusted, "not trusted");
        let file = dir.path().join("written.txt");
        let main = format!(
            "manifold.files.write({}, 'x'); manifold.show('ok');",
            Value::from(file.to_string_lossy())
        );
        assert!(matches!(tried(&main, Workdir::Home), Ok(Some(_))));
        assert!(!file.exists(), "a try wrote a file");
        assert_eq!(tried("const a = 1;", Workdir::Home), Ok(None));
    }

    /// #1025: a try reads the mod's store as it is, and what it sets only it reads back.
    #[test]
    fn a_try_reads_the_store_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let main = "const mode = manifold.store.get('mode').label;
            manifold.store.set('n', 2);
            if (mode !== 'dark' || manifold.store.get('n') !== 2) throw new Error('the store');";
        let spec = spec(dir.path(), main, Rights::All);
        let path = spec.store.clone();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = r#"{"mode":{"label":"dark"}}"#;
        std::fs::write(&path, text).unwrap();
        assert_eq!(try_start(spec), Ok(None));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// `then` shows what a promise gave or the error it failed with.
    const SHOW_IT: &str = ".then(r => manifold.show('done ' + JSON.stringify(r)),
        e => manifold.show(String(e)));";

    /// #1049: a start that shows and then throws shows nothing: only code that started has a view.
    #[test]
    fn a_start_that_throws_shows_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (_core, out, _) = by_hand(dir.path(), "manifold.show('x'); throw 1;", PER_SECOND);
        let said: Vec<Out> = out.try_iter().collect();
        assert!(!said.iter().any(|o| matches!(o, Out::Show(..))), "{said:?}");
        assert!(said.iter().any(|o| matches!(o, Out::Off(..))), "{said:?}");
    }

    #[test]
    fn agents_events_are_coalesced() {
        let dir = tempfile::tempdir().unwrap();
        let main = "manifold.on('agents',
            () => manifold.show(String(manifold.agents().length)));";
        let (mut core, out, t0) = by_hand(dir.path(), main, PER_SECOND);
        core.take(Msg::In(In::Agents(json!([1]))), t0);
        core.step(t0);
        assert_eq!(texts(&out), ["1"]);
        let t1 = t0 + Duration::from_millis(10);
        for n in 2..=4 {
            core.take(Msg::In(In::Agents(json!(vec![0; n]))), t1);
        }
        assert_eq!(core.step(t1), Some(t0 + COALESCE));
        assert!(texts(&out).is_empty());
        core.step(t0 + COALESCE);
        assert_eq!(texts(&out), ["4"]);
    }

    /// #1022: a pane header's copy reads its pane from `manifold.props()`, and hears when it
    /// changes.
    #[test]
    fn a_copy_knows_its_pane_and_hears_it_change() {
        let dir = tempfile::tempdir().unwrap();
        let main = "const draw = () => manifold.show(String(manifold.props().pane.name));
            draw();
            manifold.on('props', draw);";
        let (out, shown) = mpsc::channel();
        let (done, _) = mpsc::channel();
        let mut spec = spec(dir.path(), main, Rights::Base);
        spec.props = json!({ "pane": { "id": 1, "name": "build" } });
        let (kids, watched) = (Arc::new(Kids::default()), Default::default());
        let mut core = Core::start(spec, out, done, kids, Limits::DEFAULT, PER_SECOND, watched);
        let t0 = core.window;
        assert_eq!(texts(&shown), ["build"]);
        core.take(Msg::In(In::Props(json!({ "pane": { "id": 1, "name": "tests" } }))), t0);
        core.step(t0);
        assert_eq!(texts(&shown), ["tests"]);
        // The same pane again: no event.
        core.take(Msg::In(In::Props(json!({ "pane": { "id": 1, "name": "tests" } }))), t0);
        core.step(t0);
        assert!(texts(&shown).is_empty());
    }

    fn said(out: &Receiver<Out>) -> Vec<Value> {
        out.try_iter().filter_map(|o| if let Out::Do(_, v) = o { Some(v) } else { None }).collect()
    }

    /// #1023: a mod opens another as a dialog, a popup or a window, closes its own, acts on its
    /// terminal and a notification; what is not one of those is refused in the mod.
    #[test]
    fn a_mod_opens_overlays_and_acts_on_its_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let main = "manifold.dialog('pick', { n: 1 });
            manifold.popup('menu');
            manifold.window('log', null, { terminal: true });
            manifold.terminal.type('ls');
            manifold.notice.dismiss(4);
            manifold.close();
            const refused = [() => manifold.dialog('no such/mod'),
                () => manifold.terminal.type('x'.repeat(5000)),
                () => manifold.terminal.type('rm -rf x\\n')]
                .filter((f) => { try { f(); return false; } catch (e) { return true; } });
            manifold.window('pick', {}, null);
            manifold.show(String(refused.length));";
        let (out, said_rx) = mpsc::channel();
        let (done, _) = mpsc::channel();
        let spec = spec(dir.path(), main, Rights::Base);
        let (kids, watched) = (Arc::new(Kids::default()), Default::default());
        let core = Core::start(spec, out, done, kids, Limits::DEFAULT, PER_SECOND, watched);
        let all: Vec<Out> = said_rx.try_iter().collect();
        let shown =
            all.iter().any(|o| matches!(o, Out::Show(_, Node::Text { text, .. }) if text == "3"));
        assert!(shown, "the three wrong calls are refused");
        let (tx, rx) = mpsc::channel();
        all.into_iter().for_each(|o| tx.send(o).unwrap());
        let said = said(&rx);
        assert_eq!(
            said[0],
            json!({ "op": "overlay", "as": "dialog", "mod": "pick",
            "props": { "n": 1 }, "terminal": false, "click": false })
        );
        assert_eq!(said[1]["as"], "popup");
        assert_eq!((&said[2]["as"], &said[2]["terminal"]), (&json!("window"), &json!(true)));
        assert_eq!(said[3], json!({ "op": "terminal", "act": "type", "text": "ls" }));
        assert_eq!(said[4], json!({ "op": "notice", "act": "dismiss", "notice": "4" }));
        assert_eq!(said[5], json!({ "op": "close" }));
        // Options of `null` are none.
        assert_eq!((&said[6]["as"], &said[6]["terminal"]), (&json!("window"), &json!(false)));
        assert_eq!(said.len(), 7);
        drop(core);
    }

    /// #1064: the Activity part's copy reads the activity from its props and runs its
    /// `activity` handlers when they change; it shows a pane on a click only, and a pane's id
    /// that is no id is refused.
    #[test]
    fn a_mod_reads_the_activity_and_shows_a_pane_on_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let main = "let heard = 0, refused = 0;
            const tries = (ids) => ids.forEach((id) => {
                try { manifold.showPane(id); } catch (e) { refused += 1; }
            });
            tries(['pane-2']);
            const draw = () => manifold.show({ column: [
                heard + ':' + (manifold.activity() || {}).log + ':' + refused,
                { button: 'Go', onClick: () => tries(['', 'x'.repeat(65), 'pane-2']) }] });
            manifold.on('activity', () => { heard += 1; draw(); });
            draw();";
        let (out, said_rx) = mpsc::channel();
        let (done, _) = mpsc::channel();
        let spec = spec(dir.path(), main, Rights::Base);
        let mut core = Core::start(
            spec,
            out,
            done,
            Arc::new(Kids::default()),
            Limits::DEFAULT,
            PER_SECOND,
            Default::default(),
        );
        let t0 = core.window;
        // The view's first text and its button's click.
        let last = |rx: &Receiver<Out>| {
            let mut found = None;
            for o in rx.try_iter() {
                if let Out::Show(_, Node::Column(parts)) = o {
                    let text = match &parts[0] {
                        Node::Text { text, .. } => text.clone(),
                        _ => String::new(),
                    };
                    let click = match &parts[1] {
                        Node::Button { click, .. } => *click,
                        _ => 0,
                    };
                    found = Some((text, click));
                }
            }
            found.expect("nothing shown")
        };
        assert_eq!(last(&said_rx).0, "0:undefined:1", "a showPane without a click is refused");
        core.take(Msg::In(In::Props(json!({ "activity": { "log": "x" } }))), t0);
        core.step(t0);
        // Drawn again: the button's click is the new view's.
        let (text, click) = last(&said_rx);
        assert_eq!(text, "1:x:1", "the activity handler did not run");
        let (tx, rx) = mpsc::channel();
        core.take(Msg::In(In::Click(click)), t0);
        core.step(t0);
        said_rx.try_iter().for_each(|o| tx.send(o).unwrap());
        assert_eq!(said(&rx), [json!({ "op": "pane", "leaf": "pane-2" })]);
    }

    /// #1023: a link is answered handled by the first handler that says so; a mod without one
    /// or whose handlers pass answers that it passed.
    #[test]
    fn a_link_is_answered_handled_or_passed() {
        let dir = tempfile::tempdir().unwrap();
        let ask = |main: &str, url: &str| {
            let (out, rx) = mpsc::channel();
            let (done, _) = mpsc::channel();
            let spec = spec(dir.path(), main, Rights::Base);
            let (kids, watched) = (Arc::new(Kids::default()), Default::default());
            let mut core = Core::start(spec, out, done, kids, Limits::DEFAULT, PER_SECOND, watched);
            let t0 = core.window;
            core.take(Msg::In(In::Link { ask: 7, url: url.into() }), t0);
            core.step(t0);
            said(&rx).pop().unwrap()
        };
        let jira = "manifold.on('link', (url) => { throw new Error('first'); });
            manifold.on('link', (url) => url.includes('jira') ? 'handled' : undefined);";
        let answer = ask(jira, "https://x.jira/a");
        assert_eq!(answer, json!({ "op": "link", "ask": 7, "handled": true }));
        assert_eq!(ask(jira, "https://github.com")["handled"], false);
        assert_eq!(ask("", "https://x.jira/a")["handled"], false);
    }

    #[test]
    fn every_below_one_second_is_one_second() {
        let dir = tempfile::tempdir().unwrap();
        let main = "manifold.every(0.1, () => manifold.show('tick'));";
        let (mut core, out, t0) = by_hand(dir.path(), main, PER_SECOND);
        assert_eq!(core.step(t0 + Duration::from_millis(999)), Some(t0 + MIN_EVERY));
        assert!(texts(&out).is_empty());
        core.step(t0 + MIN_EVERY);
        assert_eq!(texts(&out), ["tick"]);
    }

    #[test]
    fn a_mod_that_reschedules_itself_at_once_is_held_to_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        let main = "let n = 0;
            const again = () => { manifold.show(String(++n)); manifold.after(0, again); };
            manifold.after(0, again);";
        let per_second = 100_000;
        let (mut core, out, t0) = by_hand(dir.path(), main, per_second);
        assert_eq!(core.step(t0), Some(t0 + SECOND));
        let first = texts(&out).len();
        assert!(first >= 1, "no call ran");
        assert!(core.spent >= per_second);
        // The same moment again: the budget is spent, nothing runs.
        assert_eq!(core.step(t0), Some(t0 + SECOND));
        assert!(texts(&out).is_empty());
        // The next second runs again and is held as much: by the time it spent. How many calls
        // fit differs by machine and load, so no count is compared.
        assert_eq!(core.step(t0 + SECOND), Some(t0 + 2 * SECOND));
        assert!(!texts(&out).is_empty(), "no call ran in the next second");
        assert!(core.spent >= per_second);
    }

    /// A call that spends more than a second's time (a large result's) is paid off in the
    /// seconds after it, not forgiven when the second ends.
    #[test]
    fn what_a_call_spends_beyond_the_budget_is_paid_off_later() {
        let dir = tempfile::tempdir().unwrap();
        let main = "manifold.on('agents', () => {
                let x = 0;
                for (let i = 0; i < 5000; i++) x += i;
                manifold.show(String(x));
            });";
        let per_second = 1;
        let (mut core, out, t0) = by_hand(dir.path(), main, per_second);
        core.take(Msg::In(In::Agents(json!([1]))), t0);
        core.step(t0);
        assert_eq!(texts(&out), ["12497500"]);
        let seconds = core.spent / per_second;
        assert!(seconds >= 2, "spent {}", core.spent);
        core.take(Msg::In(In::Agents(json!([2]))), t0 + SECOND);
        core.step(t0 + SECOND);
        assert!(texts(&out).is_empty(), "the debt was forgiven");
        core.step(t0 + SECOND * (seconds as u32 + 1));
        assert_eq!(texts(&out), ["12497500"]);
    }

    #[test]
    fn open_outside_a_click_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "
            try { manifold.open('https://github.com/a'); } catch (e) { console.log(String(e)); }
            manifold.show({ button: 'Go', onClick: () => {
                manifold.open('https://github.com/b');
                try { manifold.open('https://github.com/c'); }
                catch (e) { manifold.show(String(e)); }
            } });";
        let runner = Runner::spawn(spec(dir.path(), main, network("github.com")), tx);
        let refused = "NotAllowed: manifold.open works only on a click";
        // A call's view goes out before its log (`flush`).
        let (mut click, mut logged) = (None, false);
        while click.is_none() || !logged {
            match out.recv_timeout(WAIT).expect("no view or log") {
                Out::Log(_, log) => {
                    assert!(log.contains(refused), "{log}");
                    logged = true;
                }
                Out::Show(_, Node::Button { click: id, .. }) => click = Some(id),
                other => panic!("{other:?}"),
            }
        }
        runner.send(In::Click(click.unwrap()));
        match out.recv_timeout(WAIT).expect("no open") {
            Out::Open(_, url) => assert_eq!(url.as_str(), "https://github.com/b"),
            other => panic!("{other:?}"),
        }
        assert!(next_text(&out).contains("NotAllowed: manifold.open works once per click"));
    }

    /// #1072: WHEN Manifold's smoke list changes THEN a mod reads it and hears of it; WHEN its
    /// button is clicked THEN the action it asks for goes out, and outside a click it is refused.
    #[test]
    fn a_part_reads_manifolds_data_and_acts_only_on_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "const works = { button: 'Works', onClick: () => {
                manifold.smoke.works(7);
                try { manifold.smoke.works(8); } catch (e) { manifold.show(String(e)); }
            } };
            manifold.on('smokeChecks', () => {
                try { manifold.smoke.works(manifold.smokeChecks()[0].id); }
                catch (e) { manifold.show({ column: [String(e), works] }); }
            });
            manifold.show(works);";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::All), tx);
        runner.send(In::Part("smokeChecks", json!([{ "id": 7, "text": "Open Settings" }])));
        let refused = "Error: NotAllowed: smoke.works works only on a click";
        let click = loop {
            if let Out::Show(_, Node::Column(parts)) = out.recv_timeout(WAIT).unwrap() {
                assert!(matches!(&parts[0], Node::Text { text, .. } if text == refused));
                let Node::Button { click, .. } = parts[1] else { panic!("{parts:?}") };
                break click;
            }
        };
        runner.send(In::Click(click));
        // One action per click: the first goes out, the second is refused.
        let second = "Error: NotAllowed: one action per click, smoke.works was the second";
        let (mut acts, mut said) = (Vec::new(), false);
        let end = Instant::now() + WAIT;
        while !said {
            match out.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(Out::Act(_, act, args)) => acts.push((act, args)),
                Ok(Out::Show(_, Node::Text { text, .. })) => said = text == second,
                Ok(_) => {}
                Err(_) => panic!("the second action was not refused within 20 seconds"),
            }
        }
        assert_eq!(acts, [("smoke.works", json!({ "id": 7 }))]);
    }

    #[test]
    fn a_mod_lists_the_actions_and_runs_one_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "const a = manifold.actions()[0];
            try { manifold.act(a.name); } catch (e) { console.log(String(e)); }
            manifold.show({ button: 'Go', onClick: () => {
                manifold.act(a.name);
                const errors = [];
                try { manifold.act(a.name); } catch (e) { errors.push(String(e)); }
                try { manifold.act('no-such'); } catch (e) { errors.push(String(e)); }
                try { manifold.smoke.works(1); } catch (e) { errors.push(String(e)); }
                manifold.show(a.shortcut + ' ' + errors.join(' | '));
            } });
            manifold.on('agents', () => manifold.show(manifold.actions()[0].shortcut));";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::Base), tx);
        let (mut click, mut logged) = (None, false);
        while click.is_none() || !logged {
            match out.recv_timeout(WAIT).expect("no view or log") {
                Out::Log(_, log) => {
                    assert!(log.contains("manifold.act works only on a click"), "{log}");
                    logged = true;
                }
                Out::Show(_, Node::Button { click: id, .. }) => click = Some(id),
                other => panic!("{other:?}"),
            }
        }
        runner.send(In::Click(click.unwrap()));
        match out.recv_timeout(WAIT).expect("no act") {
            Out::Action(_, name) => assert_eq!(name, "split-row"),
            other => panic!("{other:?}"),
        }
        let said = next_text(&out);
        assert!(said.starts_with("Alt+D ") && said.contains("no action \"no-such\""), "{said}");
        assert!(said.contains("one action per click, split-row was the second"), "{said}");
        // A part's action shares the click's one.
        assert!(said.contains("one action per click, smoke.works was the second"), "{said}");
        // A changed chord: the list says the new one.
        let list = json!([{ "name": "split-row", "label": "Split right", "shortcut": "Ctrl+D" }]);
        runner.send(In::Actions(list));
        runner.send(In::Agents(json!([])));
        assert_eq!(next_text(&out), "Ctrl+D");
    }

    #[test]
    fn open_to_a_host_not_in_network_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "manifold.show({ button: 'Go', onClick: () => {
                try { manifold.open('https://example.com/'); }
                catch (e) { manifold.show(String(e)); }
            } });";
        let runner = Runner::spawn(spec(dir.path(), main, network("github.com")), tx);
        let Out::Show(_, Node::Button { click, .. }) = out.recv_timeout(WAIT).unwrap() else {
            panic!("no button")
        };
        runner.send(In::Click(click));
        let text = next_text(&out);
        assert!(text.contains("NotAllowed: network to example.com is not in mod.json"), "{text}");
    }

    #[test]
    fn fetch_to_a_host_not_in_network_never_connects() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, out) = mpsc::channel();
        let main = format!("manifold.fetch('http://127.0.0.1:{port}/'){SHOW_IT}");
        let _runner = Runner::spawn(spec(dir.path(), &main, network("github.com")), tx);
        let text = next_text(&out);
        let refused = format!("NotAllowed: network to 127.0.0.1:{port} is not in mod.json");
        assert!(text.contains(&refused), "{text}");
        assert!(listener.accept().is_err(), "the fetch connected");
    }

    /// Answers one request on `listener` with `answer`; gives the request's head in lower case.
    fn serve_once(listener: TcpListener, answer: String) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(WAIT)).unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 1024];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = conn.read(&mut buf).unwrap();
                assert!(n > 0, "the request ended early");
                seen.extend_from_slice(&buf[..n]);
            }
            // The client may stop reading early (an answer over the limit).
            let _ = conn.write_all(answer.as_bytes());
            String::from_utf8_lossy(&seen).to_ascii_lowercase()
        })
    }

    fn moved_to(port: u16) -> String {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
    }

    #[test]
    fn a_redirect_to_another_host_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let named = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let port = named.local_addr().unwrap().port();
        let other_port = other.local_addr().unwrap().port();
        let server = serve_once(named, moved_to(other_port));
        let (tx, out) = mpsc::channel();
        let main = format!("manifold.fetch('http://127.0.0.1:{port}/'){SHOW_IT}");
        let rights = network(&format!("127.0.0.1:{port}"));
        let _runner = Runner::spawn(spec(dir.path(), &main, rights), tx);
        let text = next_text(&out);
        let refused = format!("NotAllowed: network to 127.0.0.1:{other_port} is not in mod.json");
        assert!(text.contains(&refused), "{text}");
        server.join().unwrap();
        assert!(other.accept().is_err(), "the redirect was followed");
    }

    /// A mod's own `Host` would reach a site behind the one it may reach; what proves who it is
    /// stays with the origin it named.
    #[test]
    fn a_fetch_sends_its_own_host_and_no_secret_to_another_origin() {
        let dir = tempfile::tempdir().unwrap();
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = first.local_addr().unwrap().port();
        let other = second.local_addr().unwrap().port();
        let first = serve_once(first, moved_to(other));
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
        let second = serve_once(second, ok.into());
        let headers = "{ Host: 'admin.internal', Authorization: 'Bearer x', Cookie: 'c=1', \
            'X-Kept': 'yes', 'Transfer-Encoding': 'chunked' }";
        let main = format!(
            "manifold.fetch('http://127.0.0.1:{port}/', {{ headers: {headers} }}){SHOW_IT}"
        );
        let network = [port, other].map(|p| Host::parse(&format!("127.0.0.1:{p}")).unwrap());
        let rights = Rights::Needs(Needs { network: network.to_vec(), ..Needs::default() });
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec(dir.path(), &main, rights), tx);
        let text = next_text(&out);
        assert!(text.contains("\"status\":200"), "{text}");
        let (first, second) = (first.join().unwrap(), second.join().unwrap());
        assert!(first.contains(&format!("host: 127.0.0.1:{port}")), "{first}");
        assert!(!first.contains("admin.internal") && !first.contains("chunked"), "{first}");
        assert!(first.contains("authorization: bearer x") && first.contains("x-kept: yes"));
        assert!(!second.contains("authorization") && !second.contains("cookie"), "{second}");
        assert!(second.contains("x-kept: yes"), "{second}");
    }

    #[test]
    fn an_answer_over_2_mb_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = "x".repeat(io::MAX_ANSWER as usize + 1);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", body.len());
        let _server = serve_once(listener, format!("{head}Connection: close\r\n\r\n{body}"));
        let main = format!("manifold.fetch('http://127.0.0.1:{port}/'){SHOW_IT}");
        let rights = network(&format!("127.0.0.1:{port}"));
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec(dir.path(), &main, rights), tx);
        let text = next_text(&out);
        assert!(text.contains("larger than 2 MB"), "{text}");
    }

    #[test]
    fn run_refuses_what_commands_do_not_allow() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = format!("manifold.run('git', ['push']){SHOW_IT}");
        let _runner = Runner::spawn(spec(dir.path(), &main, commands(&[&["git", "status"]])), tx);
        let text = next_text(&out);
        assert!(text.contains("NotAllowed: the command git push is not in mod.json"), "{text}");
    }

    /// A program every runner has, as `commands` would name it.
    const SHELL: &str = if cfg!(windows) { "cmd" } else { "sh" };

    #[test]
    fn run_does_not_start_in_an_untrusted_folder() {
        let dir = tempfile::tempdir().unwrap();
        let main = format!("manifold.run('{SHELL}', []){SHOW_IT}");
        let mut spec = spec(dir.path(), &main, Rights::All);
        spec.workdir = Workdir::Untrusted;
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec, tx);
        let text = next_text(&out);
        assert!(text.contains("NotAllowed: the workspace's folder is not trusted"), "{text}");
    }

    #[test]
    fn a_command_gets_the_environment_but_what_env_drop_names() {
        let dir = tempfile::tempdir().unwrap();
        let (args, dropped) = if cfg!(windows) {
            ("['/c', 'set']", "USERPROFILE")
        } else {
            ("['-c', 'set']", "HOME")
        };
        assert!(std::env::var_os(dropped).is_some(), "{dropped} is not set here");
        let main = format!(
            "manifold.run('{SHELL}', {args}).then((r) => manifold.show(r.stdout.split(/\\r?\\n/)
                .filter((l) => /^(path|{dropped})=/i.test(l))
                .map((l) => l.split('=')[0].toLowerCase()).join(',')));"
        );
        let mut spec = spec(dir.path(), &main, Rights::All);
        spec.env_drop = vec![dropped.to_owned()];
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec, tx);
        assert_eq!(next_text(&out), "path");
    }

    fn alive(pid: u32) -> bool {
        if cfg!(windows) {
            let filter = format!("PID eq {pid}");
            let list = std::process::Command::new("tasklist")
                .args(["/FI", &filter, "/FO", "CSV", "/NH"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&list.stdout).contains(&format!("\"{pid}\""))
        } else {
            let probe = format!("kill -0 {pid}");
            let probe = std::process::Command::new("sh").args(["-c", &probe]).output().unwrap();
            probe.status.success()
        }
    }

    /// #1020: WHEN a mod calls the network, runs a program or reads a file outside
    /// its folder THEN the call works with no question. Every mod runs with `Rights::All`.
    #[test]
    fn with_every_right_network_programs_and_files_work() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("n.txt"), "notes").unwrap();
        let path = serde_json::to_string(&notes.join("n.txt").to_string_lossy()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi";
        let server = serve_once(listener, ok.into());
        let run =
            if cfg!(windows) { "manifold.run('whoami', [])" } else { "manifold.run('true', [])" };
        let main = format!(
            "Promise.all([
                manifold.fetch('http://127.0.0.1:{port}/').then((r) => r.text),
                {run}.then((r) => String(r.code)),
                manifold.files.read({path}),
            ]).then((a) => manifold.show(a.join(' ')), (e) => manifold.show(String(e)));"
        );
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec(dir.path(), &main, Rights::All), tx);
        assert_eq!(next_text(&out), "hi 0 notes");
        server.join().unwrap();
    }

    #[test]
    fn stopping_a_runner_ends_its_command() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _out) = mpsc::channel();
        let (main, rights) = if cfg!(windows) {
            ("manifold.run('ping', ['-n', '60', '127.0.0.1']);", commands(&[&["ping"]]))
        } else {
            ("manifold.run('sleep', ['60']);", commands(&[&["sleep"]]))
        };
        let runner = Runner::spawn(spec(dir.path(), main, rights), tx);
        let end = Instant::now() + WAIT;
        let pid = loop {
            if let Some(&pid) = runner.pids().first() {
                break pid;
            }
            assert!(Instant::now() < end, "the command did not start");
            thread::sleep(Duration::from_millis(50));
        };
        assert!(alive(pid));
        drop(runner);
        let end = Instant::now() + WAIT;
        while alive(pid) {
            assert!(Instant::now() < end, "the command still runs");
            thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn files_write_outside_write_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("x.txt");
        let read = vec![dir.path().to_path_buf()];
        let rights = Rights::Needs(Needs { read, ..Needs::default() });
        let (tx, out) = mpsc::channel();
        let path = serde_json::to_string(&target.to_string_lossy()).unwrap();
        let main = format!("manifold.files.write({path}, 'x'){SHOW_IT}");
        let _runner = Runner::spawn(spec(dir.path(), &main, rights), tx);
        let text = next_text(&out);
        assert!(text.contains("NotAllowed: writing") && text.contains("not in mod.json"), "{text}");
        assert!(!target.exists());
    }

    /// Each result waits in Manifold until the mod takes it: 16 at a time.
    #[test]
    fn a_mod_waits_for_at_most_16_results() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let read = vec![dir.path().to_path_buf()];
        let rights = Rights::Needs(Needs { read, ..Needs::default() });
        let path = serde_json::to_string(&file.to_string_lossy()).unwrap();
        let main = format!(
            "const all = Array.from({{ length: 20 }}, () => manifold.files.read({path}));
            Promise.allSettled(all).then((rs) => manifold.show(
                rs.filter((r) => r.value === 'a').length + ' read, ' +
                rs.filter((r) => String(r.reason).includes('Busy')).length + ' busy'));"
        );
        let (tx, out) = mpsc::channel();
        let _runner = Runner::spawn(spec(dir.path(), &main, rights), tx);
        assert_eq!(next_text(&out), "16 read, 4 busy");
    }

    #[test]
    fn a_mod_has_at_most_1000_timers() {
        let dir = tempfile::tempdir().unwrap();
        let main = "let refused = '';
            for (let i = 0; i < 1001; i++) {
                try { manifold.after(60, () => {}); } catch (e) { refused = String(e); }
            }
            manifold.show(refused);";
        let (_core, out, _) = by_hand(dir.path(), main, PER_SECOND);
        assert_eq!(texts(&out), ["Error: Busy: a mod has at most 1000 timers"]);
    }

    /// The store's size is counted as it changes: a key set again counts once, a removed one
    /// not at all.
    #[test]
    fn the_store_counts_each_key_once() {
        let dir = tempfile::tempdir().unwrap();
        let main = "const big = 'x'.repeat(200 * 1024), mid = 'y'.repeat(100 * 1024);
            const tries = [];
            const t = (f) => { try { f(); tries.push('ok'); } catch (e) { tries.push('no'); } };
            t(() => manifold.store.set('a', big));
            t(() => manifold.store.set('a', big + 'z'));
            t(() => manifold.store.set('b', mid));
            t(() => manifold.store.set('a', null));
            t(() => manifold.store.set('b', mid));
            manifold.show(tries.join(' '));";
        let (_core, out, _) = by_hand(dir.path(), main, PER_SECOND);
        assert_eq!(texts(&out), ["ok ok no ok ok"]);
        let saved = std::fs::read_to_string(dir.path().join("mod-data").join("test.json"));
        let saved: Value = serde_json::from_str(&saved.unwrap()).unwrap();
        assert_eq!(saved.as_object().unwrap().keys().collect::<Vec<_>>(), ["b"]);
    }

    /// A mod with no rights that sets its store in every call it gets cannot keep the disk
    /// writing: each write costs a quarter of a second's time.
    #[test]
    fn a_mod_writes_its_store_a_few_times_a_second_at_most() {
        let dir = tempfile::tempdir().unwrap();
        let main = "let n = 0;
            const tick = () => { manifold.store.set('n', ++n); manifold.after(0, tick); };
            tick();";
        let (mut core, _out, t0) = by_hand(dir.path(), main, PER_SECOND);
        core.step(t0);
        let saved = std::fs::read_to_string(dir.path().join("mod-data").join("test.json"));
        let saved: Value = serde_json::from_str(&saved.unwrap()).unwrap();
        let n = saved["n"].as_u64().unwrap();
        assert!((2..=6).contains(&n), "{n} calls in one second");
    }

    #[test]
    fn the_store_keeps_its_values_and_refuses_over_256_kb() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "manifold.store.set('a', { n: 1 });
            let refused = '';
            try { manifold.store.set('big', 'x'.repeat(300 * 1024)); }
            catch (e) { refused = String(e); }
            const a = JSON.stringify(manifold.store.get('a'));
            manifold.show(a + ' ' + manifold.store.get('big') + ' ' + refused);";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::Base), tx);
        let text = next_text(&out);
        let want = "{\"n\":1} null Error: the store would hold more than 256 KB";
        assert!(text.starts_with(want), "{text}");
        drop(runner);
        let (tx, out) = mpsc::channel();
        let main = "manifold.show(JSON.stringify(manifold.store.get('a')));";
        let _again = Runner::spawn(spec(dir.path(), main, Rights::Base), tx);
        assert_eq!(next_text(&out), "{\"n\":1}");
    }

    /// #1020: WHEN a mod's code never ends or takes too much memory THEN Manifold
    /// keeps running, the mod is off and one short line says why.
    #[test]
    fn an_endless_or_greedy_mod_ends_alone_with_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("for (;;) {}", "took too long"),
            ("const a = []; for (;;) a.push(new Uint8Array(1 << 20));", "took too much memory"),
        ];
        for (main, why) in cases {
            let (tx, out) = mpsc::channel();
            let _runner = Runner::spawn(spec(dir.path(), main, Rights::All), tx);
            let end = Instant::now() + WAIT;
            let line = loop {
                let left = end.saturating_duration_since(Instant::now());
                match out.recv_timeout(left).expect("the mod did not end") {
                    Out::Off(_, line) => break line,
                    _ => continue,
                }
            };
            assert_eq!(line, why);
        }
    }

    /// A call that took too long writes nothing of the store: the watch may have switched it off
    /// long before, and a new instance may own the store by then (#1030).
    #[test]
    fn a_call_that_took_too_long_writes_no_store() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "manifold.on('agents', () => { manifold.store.set('k', 1); for (;;) {} });";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::All), tx);
        runner.send(In::Agents(json!([])));
        let end = Instant::now() + WAIT;
        let line = loop {
            let left = end.saturating_duration_since(Instant::now());
            match out.recv_timeout(left).expect("the mod did not end") {
                Out::Off(_, line) => break line,
                _ => continue,
            }
        };
        assert_eq!(line, "took too long");
        assert!(!dir.path().join("mod-data").join("test.json").exists(), "its store was written");
    }

    /// #1020, Acceptance: a mod's call stuck in a builtin that QuickJS never interrupts is
    /// switched off by the watch, [`GRACE`] after its end, with the same line. Its thread is not
    /// waited for: it runs on until the process ends.
    #[test]
    fn a_call_stuck_in_a_builtin_is_switched_off_by_the_watch() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "manifold.on('agents', () => {
                manifold.show('stuck');
                Array.prototype.reverse.call({ length: 2 ** 53 - 1 });
            });";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::All), tx);
        runner.send(In::Agents(json!([])));
        let began = Instant::now();
        let end = began + WAIT;
        let line = loop {
            let left = end.saturating_duration_since(Instant::now());
            match out.recv_timeout(left).expect("the watch did not switch the mod off") {
                Out::Off(id, line) => {
                    assert_eq!(id, "test");
                    break line;
                }
                _ => continue,
            }
        };
        assert_eq!(line, "took too long");
        assert!(began.elapsed() >= GRACE, "off before its grace: {:?}", began.elapsed());
        // Dropped, it is no longer watched; its thread is not joined.
        drop(runner);
    }

    /// A look of the watch: a call past its end and its grace is off, once; one within it, or a
    /// mod whose runner is gone, is not.
    #[test]
    fn the_watch_switches_off_only_a_call_past_its_grace() {
        let (tx, out) = mpsc::channel();
        let now = Instant::now() + Duration::from_secs(10);
        let watched = |id: &str, end: Option<Instant>, runner: &Arc<()>| {
            let deadline = Deadline::default();
            deadline.set(end);
            let given_up = GivenUp::default();
            let (id, runner) = (id.to_owned(), Arc::downgrade(runner));
            Watched { id, deadline, given_up, out: tx.clone(), runner }
        };
        let (alive, gone) = (Arc::new(()), Arc::new(()));
        let mut list = vec![
            watched("late", Some(now - GRACE - Duration::from_millis(1)), &alive),
            watched("in time", Some(now - GRACE + Duration::from_millis(50)), &alive),
            watched("between calls", None, &alive),
            watched("dropped", Some(now - GRACE * 10), &gone),
        ];
        drop(gone);
        look(&mut list, now);
        let offs: Vec<String> = out
            .try_iter()
            .map(|o| match o {
                Out::Off(id, line) => format!("{id}: {line}"),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(offs, ["late: took too long"]);
        let left: Vec<&str> = list.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(left, ["in time", "between calls"]);
        look(&mut list, now);
        assert!(out.try_iter().next().is_none(), "said twice");
    }

    /// A runner the watch gave up on never writes its store, even when its call ends well later:
    /// a new instance may own it by then. The watch does not give up on one that is writing.
    #[test]
    fn a_runner_the_watch_gave_up_on_writes_no_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("mod-data").join("test.json");
        let main = "let n = 0; manifold.on('agents', () => manifold.store.set('n', ++n));";
        let (mut core, _out, t0) = by_hand(dir.path(), main, PER_SECOND);
        let (tx, offs) = mpsc::channel();
        let (deadline, runner) = (Deadline::default(), Arc::new(()));
        let now = Instant::now() + Duration::from_secs(10);
        deadline.set(Some(now - GRACE * 2));
        let (given_up, out) = (core.given_up.clone(), tx);
        let mut list = vec![Watched {
            id: "test".into(),
            deadline,
            given_up,
            out,
            runner: Arc::downgrade(&runner),
        }];
        let writing = core.given_up.clone();
        {
            let _writing = writing.lock().unwrap();
            look(&mut list, now);
            assert_eq!((list.len(), offs.try_iter().count()), (1, 0), "given up while it wrote");
        }
        core.take(Msg::In(In::Agents(json!([1]))), t0);
        core.step(t0);
        assert_eq!(std::fs::read_to_string(&store).unwrap(), r#"{"n":1}"#);
        look(&mut list, now);
        assert_eq!((list.len(), offs.try_iter().count()), (0, 1), "not given up");
        std::fs::write(&store, r#"{"new":1}"#).unwrap();
        core.take(Msg::In(In::Agents(json!([2]))), t0 + SECOND);
        core.step(t0 + SECOND);
        assert!(core.next_due().is_none(), "the event was not handed over");
        assert_eq!(std::fs::read_to_string(&store).unwrap(), r#"{"new":1}"#, "written over");
    }

    /// Tells `core` its pane changed (`n` makes it new), and runs what it does then.
    fn nudge(core: &mut Core, n: u32) {
        let now = core.window + SECOND;
        core.take(Msg::In(In::Props(json!({ "n": n }))), now);
        core.step(now);
    }

    fn stored(dir: &Path) -> Value {
        let saved = std::fs::read_to_string(dir.join("mod-data").join("test.json")).unwrap();
        serde_json::from_str(&saved).unwrap()
    }

    /// #1022: a mod's copies share its store. Each of two read it, then sets its own
    /// key: both stay in the file, each reads the other's, and a removed one stays removed.
    #[test]
    fn two_instances_of_a_mod_keep_each_others_keys() {
        let dir = tempfile::tempdir().unwrap();
        let main = |key: &str, other: &str| {
            format!(
                "manifold.store.get('{key}');
                manifold.on('props', () => {{
                    const on = manifold.props().n;
                    manifold.store.set('{key}', on || null);
                    manifold.show(String(manifold.store.get('{other}')));
                }});"
            )
        };
        let (mut tab, tab_out, _) = by_hand(dir.path(), &main("a", "b"), PER_SECOND);
        let (mut copy, copy_out, _) = by_hand(dir.path(), &main("b", "a"), PER_SECOND);
        nudge(&mut tab, 1);
        assert_eq!((stored(dir.path()), texts(&tab_out)), (json!({ "a": 1 }), vec!["null".into()]));
        nudge(&mut copy, 2);
        assert_eq!(stored(dir.path()), json!({ "a": 1, "b": 2 }), "the copy wrote over the tab");
        assert_eq!(texts(&copy_out), ["1"], "the copy does not read what the tab set");
        nudge(&mut tab, 0);
        assert_eq!(texts(&tab_out), ["2"], "the tab does not read what the copy set");
        nudge(&mut copy, 3);
        assert_eq!(stored(dir.path()), json!({ "b": 3 }), "the removed key came back");
    }

    /// #1022: what a call set that took too long, or of a runner the watch gave up on,
    /// is not left in the store the mod's other instances write.
    #[test]
    fn a_given_up_or_late_call_leaves_nothing_for_another_instance_to_write() {
        for (given_up, tail) in [(true, ""), (false, "for (;;) {}")] {
            let dir = tempfile::tempdir().unwrap();
            let bad =
                format!("manifold.on('props', () => {{ manifold.store.set('bad', 1); {tail} }});");
            let (out, _said) = mpsc::channel();
            let (spec, kids) = (spec(dir.path(), &bad, Rights::Base), Arc::new(Kids::default()));
            let limits =
                if given_up { Limits::DEFAULT } else { Limits { start: 5_000_000, call: 5_000 } };
            let (done, watched) = (mpsc::channel().0, Default::default());
            let mut bad = Core::start(spec, out, done, kids, limits, PER_SECOND, watched);
            let good = "manifold.on('props', () => {
                manifold.show(String(manifold.store.get('bad')));
                manifold.store.set('good', 1);
            });";
            let (mut good, shown, _) = by_hand(dir.path(), good, PER_SECOND);
            *bad.given_up.lock().unwrap() = given_up;
            nudge(&mut bad, 1);
            assert!(bad.next_due().is_none(), "the event was not handed over");
            nudge(&mut good, 1);
            assert_eq!(texts(&shown), ["null"], "given up: {given_up}");
            assert_eq!(stored(dir.path()), json!({ "good": 1 }), "given up: {given_up}");
        }
    }

    /// A call a builtin held well past its end writes no store, though the interrupt handler never
    /// saw it; nor does a start that took too long.
    #[test]
    fn a_call_that_returned_too_late_writes_no_store() {
        let late = "manifold.store.set('k', 1); Array.prototype.reverse.call({ length: 2e8 });";
        let limits = Limits { start: 5_000_000, call: 5_000 };
        let hurried = Limits { start: 20_000, ..limits };
        let event = format!("manifold.on('agents', () => {{ {late} }});");
        let start = "manifold.store.set('k', 1); for (;;) {}".to_owned();
        for (main, limits) in [(event, limits), (start, hurried)] {
            let dir = tempfile::tempdir().unwrap();
            let (out, said) = mpsc::channel();
            let (spec, kids) = (spec(dir.path(), &main, Rights::Base), Arc::new(Kids::default()));
            let done = mpsc::channel().0;
            let watched = Default::default();
            let mut core = Core::start(spec, out, done, kids, limits, PER_SECOND, watched);
            let now = core.window;
            core.take(Msg::In(In::Agents(json!([1]))), now);
            core.step(now);
            let offs = said.try_iter().filter(|o| matches!(o, Out::Off(..))).count();
            assert_eq!(offs, 1, "not ended: {main}");
            assert!(!dir.path().join("mod-data").exists(), "its store was written: {main}");
        }
    }

    #[test]
    fn a_fault_sends_off_with_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, out) = mpsc::channel();
        let main = "manifold.on('agents', () => { throw new Error('boom'); });";
        let runner = Runner::spawn(spec(dir.path(), main, Rights::Base), tx);
        runner.send(In::Agents(json!([])));
        match out.recv_timeout(WAIT).expect("no answer") {
            Out::Off(id, line) => {
                assert_eq!(id, "test");
                assert!(line.starts_with("main.js:1: ") && line.contains("boom"), "{line}");
            }
            other => panic!("{other:?}"),
        }
    }
}
