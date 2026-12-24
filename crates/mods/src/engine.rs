//! The mods' engine (#1020): QuickJS-NG, native, one runtime per mod. A mod runs with the user's
//! rights, so the engine guards only Manifold itself: a call into the mod that runs past its time
//! is interrupted, its memory is capped at 32 MiB (by its own allocator, `memory`) and its stack at
//! 512 KiB, and any of that ends this instance only. The mod gets no quickjs-libc module (`std`, `os`): what it reaches is what
//! [`Calls`] answers.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::promise::PromiseState;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Error, Function, Module, Runtime, Value,
};
use serde_json::Value as Json;

use crate::folder::ModFiles;
use crate::memory::{Capped, Meter};

/// The API every mod starts with.
pub const PRELUDE: &str = include_str!("prelude.js");
/// The memory a mod's runtime may allocate, its blocks' headers included.
pub const MEMORY_LIMIT: usize = 32 << 20;
/// QuickJS's own stack limit; a mod's thread has more (`runner::STACK`).
pub const STACK_LIMIT: usize = 512 << 10;
/// A request from the mod larger than this ends the mod.
const MAX_REQUEST: usize = 4 << 20;
/// Time a call gets beyond [`Limits::call`] per byte it hands the mod, in nanoseconds: it reads a
/// result into a string and parses it, and a mod parses a fetch's answer again, so its 2 MB must
/// not end the mod on a slow or busy PC. The Windows test VM took about 150 ns per byte for the
/// largest answer (#1030's CI): 1 µs leaves more than six times that, and the call's clock still
/// ends a mod that loops on such a result: after its 100 ms and 1 µs per byte of the event (some
/// seconds for the largest answer), on the mod's own thread.
const NANOS_PER_BYTE: u64 = 1_000;
/// The longest fault line, in characters.
const FAULT_LINE: usize = 300;
/// What Manifold's own work in a call's requests (reading the store, a view) adds to the call's
/// time at most: it is not the mod's, though the budget still charges it.
pub const HOST_ALLOWANCE: Duration = Duration::from_secs(2);

/// How far past its end a call that returned by itself, never interrupted, may come in: the clock
/// is real time, and a PC that stalls (swap, a heavy build) must not switch off a healthy mod. Less
/// than the watch's `runner::GRACE`, so a call the watch gave up on is always one too long.
pub const LATE: Duration = Duration::from_secs(1);

/// The end of the call in progress, where other threads read it: a builtin of QuickJS that loops
/// natively (`Array.prototype.reverse` on a huge array-like) never asks the interrupt handler, so
/// the runner's watch looks at this from outside the mod's thread.
#[derive(Clone, Debug, Default)]
pub struct Deadline(Arc<AtomicU64>);

impl Deadline {
    /// The deadline in effect, `None` between calls.
    pub fn get(&self) -> Option<Instant> {
        match self.0.load(Ordering::Acquire) {
            0 => None,
            micros => Some(*base() + Duration::from_micros(micros - 1)),
        }
    }

    pub(crate) fn set(&self, at: Option<Instant>) {
        let micros = at.map_or(0, |at| {
            let micros = at.saturating_duration_since(*base()).as_micros();
            u64::try_from(micros).unwrap_or(u64::MAX - 1) + 1
        });
        self.0.store(micros, Ordering::Release);
    }
}

/// What every [`Deadline`] counts from.
fn base() -> &'static Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now)
}

/// Time for one call into the mod, in microseconds.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The start: the prelude and the mod's modules.
    pub start: u64,
    /// An event, a timer, a click or a result.
    pub call: u64,
}

impl Limits {
    /// 100 ms per call, a second for the start: the guide's "Agents today" with 100 agents takes
    /// well under a millisecond natively.
    pub const DEFAULT: Limits = Limits { start: 1_000_000, call: 100_000 };
}

/// What a mod asks of Manifold: a request (`{"op": …}`) and its answer (`{"ok": …}` or
/// `{"error": "…"}`), or none.
pub trait Calls {
    fn call(&mut self, request: Json) -> Option<Json>;
}

/// Why an instance ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Its code threw (or failed to load): the line names the file and line where it can.
    Thrown(String),
    TooLong,
    OutOfMemory,
    /// The engine stopped otherwise (a request too large, a runtime that did not start).
    Broken(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::Thrown(line) => f.write_str(line),
            Fault::TooLong => f.write_str("took too long"),
            Fault::OutOfMemory => f.write_str("took too much memory"),
            Fault::Broken(why) => write!(f, "stopped: {why}"),
        }
    }
}

/// What the runtime's callbacks and the instance share.
struct Shared {
    calls: RefCell<Box<dyn Calls + Send>>,
    /// The end of the call in progress.
    deadline: Cell<Option<Instant>>,
    /// The same, for the runner's watch.
    published: Deadline,
    /// What Manifold's own work added to the call's time so far: [`HOST_ALLOWANCE`] at most.
    host_time: Cell<Duration>,
    /// The interrupt handler (or a request too late) ended the call: past its deadline, or broken.
    interrupted: Cell<bool>,
    /// Why the mod must end though its code did not throw.
    broken: RefCell<Option<String>>,
    /// The first promise rejected with no handler during a call: a fault once its jobs ran.
    unhandled: RefCell<Option<String>>,
    /// What the runtime holds, and whether a block was refused during the call.
    memory: Rc<Meter>,
}

/// A running mod's engine. Not `Send`: it lives on its mod's thread.
pub struct Instance {
    // Dropped before the runtime, which it holds a reference to.
    context: Context,
    _runtime: Runtime,
    shared: Rc<Shared>,
    limits: Limits,
    used: u64,
}

impl Instance {
    /// Starts the mod of `files`, running `main` first.
    pub fn start(
        files: &ModFiles,
        main: &str,
        calls: Box<dyn Calls + Send>,
        limits: Limits,
    ) -> Result<Instance, Fault> {
        Instance::start_watched(files, main, calls, limits, Deadline::default())
    }

    /// [`Instance::start`], each call's deadline published in `deadline`, the start's included.
    pub fn start_watched(
        files: &ModFiles,
        main: &str,
        calls: Box<dyn Calls + Send>,
        limits: Limits,
        deadline: Deadline,
    ) -> Result<Instance, Fault> {
        let broken = |e: Error| Fault::Broken(format!("the engine did not start: {e}"));
        let Some(source) = files.files.get(main).cloned() else {
            return Err(Fault::Thrown(format!("{main} is not in the mod's folder")));
        };
        let shared = Rc::new(Shared {
            calls: RefCell::new(calls),
            deadline: Cell::new(None),
            published: deadline,
            host_time: Cell::new(Duration::ZERO),
            interrupted: Cell::new(false),
            broken: RefCell::new(None),
            unhandled: RefCell::new(None),
            memory: Rc::default(),
        });
        // The allocator holds the limit: QuickJS's own would refuse before anyone hears of it.
        let allocator = Capped::new(MEMORY_LIMIT, shared.memory.clone());
        let runtime = Runtime::new_with_alloc(allocator).map_err(broken)?;
        runtime.set_max_stack_size(STACK_LIMIT);
        let own = Files(files.files.clone());
        runtime.set_loader(own.clone(), own);
        let tracked = shared.clone();
        runtime.set_host_promise_rejection_tracker(Some(Box::new(
            move |ctx, _promise, reason, handled| {
                if handled {
                    *tracked.unhandled.borrow_mut() = None;
                    return;
                }
                if tracked.unhandled.borrow().is_some() {
                    return;
                }
                // The line first: its `message` or `stack` is the mod's code, which may reject
                // another promise and so come back here.
                let line = reason_line(&ctx, reason);
                tracked.unhandled.borrow_mut().get_or_insert(line);
            },
        )));
        let watched = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let stop = watched.late() || watched.broken.borrow().is_some();
            if stop {
                watched.interrupted.set(true);
            }
            stop
        })));
        let context = Context::full(&runtime).map_err(broken)?;
        let mut this = Instance { context, _runtime: runtime, shared, limits, used: 0 };
        let host = this.shared.clone();
        let main = main.to_owned();
        this.pass(limits.start, move |ctx| {
            let call = Function::new(ctx.clone(), move |ctx: Ctx<'_>, request: String| {
                host_call(&ctx, &host, request)
            })
            .map_err(|e| e.to_string())?;
            ctx.globals().set("__call", call).map_err(|e| e.to_string())?;
            // The prelude keeps `__call` to itself: the mod reaches it only through `manifold`.
            ctx.eval::<(), _>(PRELUDE).catch(ctx).map_err(|e| caught_line(ctx, e, "prelude"))?;
            let done = Module::evaluate(ctx.clone(), main.as_str(), source)
                .catch(ctx)
                .map_err(|e| caught_line(ctx, e, &main))?;
            drain(ctx)?;
            if let PromiseState::Rejected = done.state() {
                let reason = done.result::<Value>().and_then(|r| r.err());
                let reason =
                    reason.map(|e| caught_line(ctx, CaughtError::from_error(ctx, e), &main));
                return Err(reason.unwrap_or_else(|| format!("{main} failed")));
            }
            Ok(())
        })?;
        Ok(this)
    }

    /// Hands the mod an event: `{"kind": "agents"}`, `{"kind": "timer", "id": 3}`,
    /// `{"kind": "click", "id": 7}`, `{"kind": "result", "id": 5, "ok": …}`.
    pub fn event(&mut self, event: &Json) -> Result<(), Fault> {
        let input = event.to_string();
        let time = self.limits.call + NANOS_PER_BYTE * input.len() as u64 / 1000;
        self.pass(time, move |ctx| {
            let event: Function = ctx
                .globals()
                .get("__event")
                .map_err(|_| "the prelude has no __event".to_string())?;
            event.call::<_, ()>((input,)).catch(ctx).map_err(|e| caught_line(ctx, e, "event"))?;
            drain(ctx)
        })
    }

    /// The time the last call took, in microseconds (at least 1).
    pub fn time_used(&self) -> u64 {
        self.used
    }

    /// Runs `work` in the mod's context within `micros`, and judges how it ended. One that ended
    /// [`LATE`] past its deadline took too long even where the engine never asked the interrupt
    /// handler: a builtin or a slow request never does.
    fn pass(
        &mut self,
        micros: u64,
        work: impl FnOnce(&Ctx<'_>) -> Result<(), String>,
    ) -> Result<(), Fault> {
        let shared = &self.shared;
        let began = Instant::now();
        shared.set_deadline(Some(began + Duration::from_micros(micros)));
        shared.host_time.set(Duration::ZERO);
        shared.interrupted.set(false);
        shared.memory.start_pass();
        let done = self.context.with(|ctx| work(&ctx));
        let late = shared.late_by(LATE);
        shared.set_deadline(None);
        let unhandled = shared.unhandled.borrow_mut().take();
        let done = done.and_then(|()| unhandled.map_or(Ok(()), Err));
        self.used = (began.elapsed().as_micros() as u64).max(1);
        if let Some(why) = shared.broken.borrow().clone() {
            return Err(Fault::Broken(why));
        }
        if late || shared.interrupted.get() {
            return Err(Fault::TooLong);
        }
        done.map_err(|line| {
            // A refused block is the reason even where the mod saw only `null` thrown: there was
            // no room left for the error.
            let line = one_line(&line);
            if shared.memory.refused() || line.contains("out of memory") {
                Fault::OutOfMemory
            } else {
                Fault::Thrown(line)
            }
        })
    }
}

impl Shared {
    /// Whether the call in progress is past its end, the time given back to it included.
    fn late(&self) -> bool {
        self.late_by(Duration::ZERO)
    }

    /// [`Shared::late`] by at least `more`.
    fn late_by(&self, more: Duration) -> bool {
        self.deadline.get().is_some_and(|end| Instant::now() >= end + more)
    }

    fn set_deadline(&self, at: Option<Instant>) {
        self.deadline.set(at);
        self.published.set(at);
    }
}

/// The prelude's `__call(text)`: the mod's request handed to [`Calls`], the answer as JSON text.
/// The time Manifold took for it moves the call's end on by as much, up to [`HOST_ALLOWANCE`] per call:
/// its own file work, a slow disk's write, must not end a mod. A request after the call's end is
/// not served: it ends the call as the interrupt handler would (QuickJS asks that one only every
/// few thousand steps, and a loop of slow requests takes few).
fn host_call(ctx: &Ctx<'_>, shared: &Shared, request: String) -> rquickjs::Result<Option<String>> {
    if request.len() > MAX_REQUEST {
        // Ends the mod at the interrupt handler's next look, and at the end of the call at the
        // latest.
        *shared.broken.borrow_mut() = Some("a request larger than 4 MB".into());
        return Ok(None);
    }
    if shared.late() {
        shared.interrupted.set(true);
        // An internal error: no `catch` of the mod's takes it.
        return Err(rquickjs::Exception::throw_internal(ctx, "took too long"));
    }
    let Ok(request) = serde_json::from_str::<Json>(&request) else { return Ok(None) };
    let began = Instant::now();
    let given = shared.host_time.get();
    let left = HOST_ALLOWANCE.saturating_sub(given);
    // The watch counts from the latest end this request can lead to: it must not give up on a
    // call that is in time once the request's own time is given back.
    shared.published.set(shared.deadline.get().map(|end| end + left));
    let answer = shared.calls.borrow_mut().call(request);
    let more = began.elapsed().min(left);
    shared.host_time.set(given + more);
    if let Some(end) = shared.deadline.get() {
        shared.set_deadline(Some(end + more));
    }
    Ok(answer.map(|answer| answer.to_string()))
}

/// Runs the pending jobs; a job that throws is the call's fault (a promise left rejected with no
/// handler is too: [`Instance::pass`] looks).
fn drain(ctx: &Ctx<'_>) -> Result<(), String> {
    if let Err(job) = ctx.drain_jobs() {
        let reason = job.into_value(ctx).map(|v| reason_line(ctx, v));
        return Err(reason.unwrap_or_else(|_| "a job failed".into()));
    }
    Ok(())
}

fn caught_line(ctx: &Ctx<'_>, error: CaughtError<'_>, place: &str) -> String {
    match error {
        CaughtError::Exception(e) => exception_line(e.message(), e.stack(), place),
        CaughtError::Value(v) => reason_line(ctx, v),
        CaughtError::Error(e) => format!("{place}: {e}"),
    }
}

fn reason_line(_ctx: &Ctx<'_>, reason: Value<'_>) -> String {
    if let Some(e) = reason.as_exception() {
        return exception_line(e.message(), e.stack(), "");
    }
    if let Some(s) = reason.as_string().and_then(|s| s.to_string().ok()) {
        return s;
    }
    "threw a value that is not an Error".into()
}

/// The name QuickJS gives the prelude, which `ctx.eval` runs: no file of the mod.
const PRELUDE_FILE: &str = "eval_script";

/// `<file>:<line>: <message>` from an exception's stack (QuickJS's `at f (main.js:12:5)` or
/// `at main.js:12:5`), or the message alone where the stack names no place. The prelude's own
/// frames are passed over (#1181): a call of `manifold.on` that throws names the mod's line.
fn exception_line(message: Option<String>, stack: Option<String>, place: &str) -> String {
    let message = message.unwrap_or_else(|| "an error".into());
    let at = stack.as_deref().and_then(|stack| {
        stack.lines().find_map(|line| {
            let line = line.trim().strip_prefix("at ")?;
            let spot = match (line.rfind('('), line.ends_with(')')) {
                (Some(open), true) => &line[open + 1..line.len() - 1],
                _ => line,
            };
            let mut parts = spot.rsplitn(3, ':');
            let (_col, row, file) = (parts.next()?, parts.next()?, parts.next()?);
            if file == PRELUDE_FILE {
                return None;
            }
            row.parse::<u32>().ok()?;
            Some(format!("{file}:{row}"))
        })
    });
    match (at, place) {
        (Some(at), _) => format!("{at}: {message}"),
        (None, "") => message,
        (None, place) => format!("{place}: {message}"),
    }
}

/// The mod's own files: the only modules there are.
#[derive(Clone)]
struct Files(BTreeMap<String, String>);

impl Resolver for Files {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let refused = || Error::new_resolving_message(base, name, "import outside the mod");
        if !(name.starts_with("./") || name.starts_with("../")) {
            return Err(refused());
        }
        let mut path: Vec<&str> = base.split('/').collect();
        path.pop();
        for part in name.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    path.pop().ok_or_else(refused)?;
                }
                part => path.push(part),
            }
        }
        let path = path.join("/");
        if self.0.contains_key(&path) { Ok(path) } else { Err(refused()) }
    }
}

impl Loader for Files {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let source = self.0.get(name).ok_or_else(|| Error::new_loading(name))?;
        Module::declare(ctx.clone(), name, source.as_str())
    }
}

/// The first line of a mod's own words that says something, without control characters, cut to
/// 300 characters.
pub fn one_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let mut line: String =
        line.chars().map(|c| if c.is_control() { ' ' } else { c }).take(FAULT_LINE + 1).collect();
    if line.chars().count() > FAULT_LINE {
        line = line.chars().take(FAULT_LINE).chain(['…']).collect();
    }
    line
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::*;

    /// Records every request; `agents` answers `agents`, everything else `{"ok": null}`.
    #[derive(Clone, Default)]
    struct Record {
        seen: Arc<Mutex<Vec<Value>>>,
        agents: Value,
    }

    impl Calls for Record {
        fn call(&mut self, request: Value) -> Option<Value> {
            let answer = match request["op"].as_str() {
                Some("agents") => json!({ "ok": self.agents }),
                _ => json!({ "ok": null }),
            };
            self.seen.lock().unwrap().push(request);
            Some(answer)
        }
    }

    impl Record {
        fn shown(&self) -> Vec<Value> {
            let seen = self.seen.lock().unwrap();
            seen.iter().filter(|r| r["op"] == "show").map(|r| r["view"].clone()).collect()
        }
    }

    fn files(list: &[(&str, &str)]) -> ModFiles {
        let mut files = ModFiles::default();
        for (path, text) in list {
            files.files.insert(path.to_string(), text.to_string());
        }
        files
    }

    fn start(main: &str) -> (Result<Instance, Fault>, Record) {
        start_with(&[("main.js", main)], Limits::DEFAULT)
    }

    fn start_with(list: &[(&str, &str)], limits: Limits) -> (Result<Instance, Fault>, Record) {
        let record = Record::default();
        let instance = Instance::start(&files(list), "main.js", Box::new(record.clone()), limits);
        (instance, record)
    }

    #[test]
    fn a_mod_shows_a_view() {
        let (instance, record) = start(r#"manifold.show({ column: ["hi"] });"#);
        instance.unwrap();
        assert_eq!(record.shown(), [json!({ "column": ["hi"] })]);
    }

    #[test]
    fn a_throw_at_start_is_a_fault_with_file_and_line() {
        let (instance, _) = start("const x = 1;\n\nnoSuchThing();\n");
        let Err(Fault::Thrown(line)) = instance else { panic!("no fault") };
        assert!(line.starts_with("main.js:3: "), "{line}");
        assert!(line.contains("noSuchThing"), "{line}");
    }

    #[test]
    fn an_import_of_another_file_of_the_mod_works() {
        let list = [
            ("main.js", r#"import { word } from "./lib/a.js"; manifold.show(word);"#),
            ("lib/a.js", r#"export const word = "hi";"#),
        ];
        let (instance, record) = start_with(&list, Limits::DEFAULT);
        instance.unwrap();
        assert_eq!(record.shown(), [json!("hi")]);
    }

    #[test]
    fn an_import_outside_the_mod_fails() {
        for import in ["../x.js", "std", "os", "/etc/hosts", "https://example.com/x.js"] {
            let (instance, _) = start(&format!(r#"import "{import}";"#));
            assert!(matches!(instance, Err(Fault::Thrown(_))), "{import}");
        }
    }

    /// Runs `test` on a thread of its own, as a mod's thread with its stack, and gives what it
    /// returned; fails once it ran `secs` seconds: a regression that runs on fails the test
    /// instead of hanging the whole run. The thread of one that ran on is left behind.
    pub(crate) fn within<T: Send + 'static>(
        secs: u64,
        test: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .stack_size(4 << 20)
            .spawn(move || {
                let _ = tx.send(test());
            })
            .unwrap();
        match rx.recv_timeout(Duration::from_secs(secs)) {
            Ok(done) => done,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("still running after {secs} s")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("the test panicked"),
        }
    }

    #[test]
    fn an_endless_loop_is_interrupted() {
        within(30, || {
            let limits = Limits { start: 200_000, call: 50_000 };
            let looping = [("main.js", "manifold.on('agents', () => { while (true) {} });")];
            let (instance, _) = start_with(&looping, limits);
            let mut instance = instance.unwrap();
            assert_eq!(instance.event(&json!({ "kind": "agents" })).unwrap_err(), Fault::TooLong);
            let (instance, _) = start_with(&[("main.js", "for (;;) {}")], limits);
            assert_eq!(instance.err(), Some(Fault::TooLong));
            // The interruption is no exception a mod can catch.
            let caught = "for (;;) { try { for (;;) {} } catch (e) {} }";
            let (instance, _) = start_with(&[("main.js", caught)], limits);
            assert_eq!(instance.err(), Some(Fault::TooLong));
        });
    }

    /// Big blocks, and many small ones: with the small ones there is no room left even for the
    /// error, and QuickJS throws `null`, at the module's top and inside a function alike. Time
    /// enough, so the memory runs out first.
    #[test]
    fn allocating_past_32_mb_is_out_of_memory() {
        // Time for the small ones only: big blocks fill 32 MB at once, and a cap that broke would
        // not fill the runner's memory for long.
        let roomy = Limits { start: 20_000_000, ..Limits::DEFAULT };
        let mains = [
            ("const a = []; for (;;) a.push(new Uint8Array(1 << 20));", Limits::DEFAULT),
            ("const a = []; for (;;) a.push({});", roomy),
            ("function f() { const a = []; for (;;) a.push({}); } f();", roomy),
        ];
        for (main, roomy) in mains {
            let fault = within(60, move || start_with(&[("main.js", main)], roomy).0.err());
            assert_eq!(fault, Some(Fault::OutOfMemory), "{main}");
        }
    }

    /// With no room even for the error, QuickJS throws a value a mod can catch: one that did
    /// goes on once its memory is free again, and a block refused in one call is no reason for a
    /// later call's end: that one's own throw is. (With room for the error object, out of memory
    /// is an internal error, which no `catch` takes.)
    #[test]
    fn a_refusal_counts_only_for_its_own_call() {
        let main = "const fill = () => { const a = []; for (;;) a.push({}); };
            let said = 'not caught';
            try { fill(); } catch (e) { said = 'caught'; }
            manifold.show(said);
            manifold.on('agents', () => { throw new Error('mine'); });";
        let (shown, next) = within(60, move || {
            let roomy = Limits { start: 20_000_000, ..Limits::DEFAULT };
            let (instance, record) = start_with(&[("main.js", main)], roomy);
            let next = instance.unwrap().event(&json!({ "kind": "agents" }));
            (record.shown(), next)
        });
        assert_eq!(shown, [json!("caught")]);
        let Err(Fault::Thrown(line)) = next else { panic!("{next:?}") };
        assert!(line.ends_with("mine"), "{line}");
    }

    /// Answers every request after `pause`, as a slow disk's write would.
    struct Slow(Duration);

    impl Calls for Slow {
        fn call(&mut self, _: Value) -> Option<Value> {
            std::thread::sleep(self.0);
            Some(json!({ "ok": null }))
        }
    }

    /// Manifold's own work in a request (here 150 ms, more than the call's 100 ms) is not the
    /// mod's: the mod is not ended for it, and the budget still charges it. More than
    /// [`HOST_ALLOWANCE`] of it in one call is not given.
    #[test]
    fn manifolds_own_time_in_a_request_is_not_the_mods() {
        // Two requests: without the time given back, the second one comes in past the call's end.
        let main =
            "manifold.on('agents', () => { manifold.store.get('x'); manifold.store.get('y'); });";
        let mut files = ModFiles::default();
        files.files.insert("main.js".into(), main.into());
        let (done, used) = within(30, move || {
            let calls = Box::new(Slow(Duration::from_millis(150)));
            let mut instance = Instance::start(&files, "main.js", calls, Limits::DEFAULT).unwrap();
            let done = instance.event(&json!({ "kind": "agents" }));
            (done, instance.time_used())
        });
        assert_eq!(done, Ok(()), "a mod was ended for Manifold's own time");
        assert!(used >= 150_000, "the budget was not charged: {used} µs");
        let main = "manifold.on('agents', () => { for (;;) manifold.store.get('x'); });";
        let mut files = ModFiles::default();
        files.files.insert("main.js".into(), main.into());
        let done = within(30, move || {
            let calls = Box::new(Slow(Duration::from_millis(400)));
            let mut instance = Instance::start(&files, "main.js", calls, Limits::DEFAULT).unwrap();
            instance.event(&json!({ "kind": "agents" }))
        });
        assert_eq!(done, Err(Fault::TooLong), "requests without end gave the mod more time");
    }

    /// A call that returned by itself is judged with a margin, as the PC may have stalled: a
    /// little past its end it is fine, [`LATE`] past it took too long, though the interrupt handler
    /// was never asked. The start too. (The stall here: a request slower than what is given back.)
    #[test]
    fn a_call_that_returned_is_too_long_only_past_the_margin() {
        let run = |main: &'static str, late: Duration| {
            within(60, move || {
                let mut files = ModFiles::default();
                files.files.insert("main.js".into(), main.into());
                let limits = Limits { start: 100_000, call: 100_000 };
                let calls = Box::new(Slow(HOST_ALLOWANCE + Duration::from_millis(100) + late));
                let mut instance = Instance::start(&files, "main.js", calls, limits)?;
                instance.event(&json!({ "kind": "agents" }))
            })
        };
        let (start, event) = (
            "manifold.store.get('x');",
            "manifold.on('agents', () => { manifold.store.get('x'); });",
        );
        for main in [start, event] {
            assert_eq!(run(main, Duration::from_millis(200)), Ok(()), "a stall ended: {main}");
            assert_eq!(run(main, LATE), Err(Fault::TooLong), "{main}");
        }
    }

    /// The prelude takes `__call` with it, so a mod's code can only make the calls the notice's
    /// scan knows by name (#1020); every call of `manifold` still works, at the start and later.
    #[test]
    fn the_raw_call_is_not_the_mods() {
        let main = "manifold.show(typeof __call + ' ' + ('__call' in globalThis));
            manifold.on('agents', () => manifold.show(String(manifold.agents() === null)));";
        let (instance, record) = start(main);
        instance.unwrap().event(&json!({ "kind": "agents" })).unwrap();
        assert_eq!(record.shown(), [json!("undefined false"), json!("false")]);
    }

    /// The deadline a watch outside the mod's thread reads: set for each call, the start's too,
    /// and gone between calls.
    #[test]
    fn each_calls_deadline_is_published() {
        let deadline = Deadline::default();
        let seen = Arc::new(std::sync::Mutex::new(None));
        struct Look(Deadline, Arc<std::sync::Mutex<Option<Instant>>>);
        impl Calls for Look {
            fn call(&mut self, _: Value) -> Option<Value> {
                *self.1.lock().unwrap() = self.0.get();
                Some(json!({ "ok": null }))
            }
        }
        let mut files = ModFiles::default();
        files.files.insert("main.js".into(), "manifold.store.get('x');".into());
        let calls = Box::new(Look(deadline.clone(), seen.clone()));
        let before = Instant::now();
        let instance =
            Instance::start_watched(&files, "main.js", calls, Limits::DEFAULT, deadline.clone());
        assert!(instance.is_ok());
        let during = seen.lock().unwrap().expect("no deadline during the start");
        // With what the request may give back: the watch gives up on no call still in time.
        let latest = Duration::from_micros(Limits::DEFAULT.start) + HOST_ALLOWANCE;
        assert!(during >= before + latest, "{during:?}");
        assert_eq!(deadline.get(), None, "a deadline between calls");
    }

    #[test]
    fn a_fault_leaves_other_instances_running() {
        let (first, record) = start("manifold.on('agents', () => manifold.show('still here'));");
        let mut first = first.unwrap();
        let (second, _) = start("throw new Error('broken');");
        assert!(second.is_err());
        first.event(&json!({ "kind": "agents" })).unwrap();
        assert_eq!(record.shown(), [json!("still here")]);
    }

    #[test]
    fn a_fault_is_one_short_line() {
        let (instance, _) = start("throw new Error('x'.repeat(5000) + '\\nsecond line');");
        let Err(Fault::Thrown(line)) = instance else { panic!("no fault") };
        assert!(line.starts_with("main.js:1: x"), "{line}");
        assert!(!line.contains('\n') && line.chars().count() <= FAULT_LINE + 1, "{line}");
        assert!(line.ends_with('…'), "{line}");
        let (instance, _) = start("throw new Error('a\\rb\\u001b[31mc');");
        assert_eq!(instance.err(), Some(Fault::Thrown("main.js:1: a b [31mc".into())));
    }

    /// #1181: WHEN a mod's call of Manifold fails THEN its line names the mod's file
    /// and that file's line, not the prelude's.
    #[test]
    fn a_failed_call_names_the_mods_own_line() {
        let (instance, _) = start("const a = 1;\nmanifold.on('nope', () => {});");
        let Err(Fault::Thrown(line)) = instance else { panic!("no fault") };
        assert!(line.starts_with("main.js:2: manifold.on: there is no event"), "{line}");
    }

    /// A rejection whose `message` getter rejects another promise comes back into the tracker
    /// while its line is built: the mod ends with a line, Manifold does not panic. (rquickjs keeps
    /// a callback's panic and goes on with it at the next exception: the throw after it.)
    #[test]
    fn a_rejection_that_rejects_again_while_read_is_a_fault() {
        let main = "manifold.on('agents', () => {
                const e = new Error('outer');
                Object.defineProperty(e, 'message', { get() {
                    Promise.reject(new Error('inner'));
                    return 'outer';
                } });
                Promise.reject(e);
                throw new Error('after');
            });";
        let (instance, _) = start(main);
        let mut instance = instance.unwrap();
        let done = instance.event(&json!({ "kind": "agents" }));
        assert!(matches!(done, Err(Fault::Thrown(_))), "{done:?}");
    }

    #[test]
    fn a_syntax_error_names_its_line() {
        let (instance, _) = start("const a = 1;\nlet = ;\n");
        let Err(Fault::Thrown(line)) = instance else { panic!("no fault") };
        assert!(line.starts_with("main.js:2"), "{line}");
    }

    /// A fetch's largest answer, JSON as an API gives it (a character beyond ASCII in it), is
    /// read and parsed by the mod, which is not ended for it. No share of the clock is asserted:
    /// real time differs by machine and load (#1030's Windows run took 92 % of the old budget).
    #[test]
    fn a_result_of_the_largest_answer_reaches_the_mod() {
        let main = "manifold.fetch('https://example.com/')
            .then((r) => manifold.show(String(JSON.parse(r.text).length)));";
        let (instance, record) = start(main);
        let mut instance = instance.unwrap();
        let fetch = record.seen.lock().unwrap().iter().find(|r| r["op"] == "fetch").cloned();
        let id = fetch.expect("no fetch")["id"].as_u64().unwrap();
        let run = |i: usize| {
            json!({ "id": i, "title": format!("Build \"{i}\" – grün"), "status": "completed",
                "url": format!("https://github.com/owner/repo/actions/runs/{i}") })
        };
        let mut runs = Vec::new();
        let mut size = 0;
        while size < crate::io::MAX_ANSWER as usize - 200 {
            let run = run(runs.len());
            size += run.to_string().len() + 1;
            runs.push(run);
        }
        let count = runs.len().to_string();
        let text = Value::Array(runs).to_string();
        let answer = json!({ "status": 200, "headers": {}, "text": text });
        let event = json!({ "kind": "result", "id": id, "ok": answer });
        let given = Limits::DEFAULT.call + NANOS_PER_BYTE * event.to_string().len() as u64 / 1000;
        assert!(given >= 2_000_000, "a 2 MB result gets {given} µs");
        let done = instance.event(&event);
        assert_eq!(done, Ok(()), "the mod was ended for its largest answer");
        assert_eq!(record.shown(), [json!(count)]);
    }

    #[test]
    fn a_mod_that_calls_itself_without_end_stops_alone() {
        let (instance, _) = start("const f = (n) => f(n + 1) + 1; f(0);");
        assert!(instance.is_err());
        let (other, record) = start("manifold.show('still here');");
        other.unwrap();
        assert_eq!(record.shown(), [json!("still here")]);
    }

    #[test]
    fn a_request_over_4_mb_stops_the_mod() {
        let roomy = Limits { start: 10_000_000, ..Limits::DEFAULT };
        let (instance, record) =
            start_with(&[("main.js", "manifold.show('x'.repeat(5 << 20));")], roomy);
        assert!(matches!(instance, Err(Fault::Broken(_))), "{:?}", instance.err());
        assert!(record.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_click_calls_the_buttons_function() {
        let main = "manifold.show({ button: 'Go', onClick: () => manifold.show('clicked') });";
        let (instance, record) = start(main);
        let mut instance = instance.unwrap();
        let id = record.shown()[0]["onClick"].as_u64().unwrap();
        instance.event(&json!({ "kind": "click", "id": id })).unwrap();
        assert_eq!(record.shown()[1], json!("clicked"));
    }

    /// The guide's "Agents today" with 100 agents: its start and an event fit in the time a mod
    /// gets, so the mod is not ended. No share of the clock is asserted, as for the largest
    /// answer above.
    #[test]
    fn the_small_examples_fit_in_their_time() {
        let (_, _, main) = crate::guide::EXAMPLES[0];
        let state = ["working", "needsYou", "done", "idle"];
        let agent = |i: usize| {
            json!({ "id": i.to_string(), "name": format!("agent {i}"), "tab": "work",
                "agent": "claude", "state": state[i % 4], "detail": "", "since": 0 })
        };
        let record = Record { agents: (0..100).map(agent).collect(), ..Record::default() };
        let calls = Box::new(record.clone());
        let files = files(&[("main.js", main)]);
        let mut instance = Instance::start(&files, "main.js", calls, Limits::DEFAULT).unwrap();
        let done = instance.event(&json!({ "kind": "agents" }));
        assert_eq!(done, Ok(()), "the mod was ended for an agents event of 100 agents");
        assert_eq!(record.shown()[1]["column"].as_array().unwrap().len(), 101);
    }
}
