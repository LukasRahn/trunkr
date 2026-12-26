//! An agent's MCP on stdio, passed on to a server at an address (the helper's `--mcp-run` for one).
//! The agent's messages go out as they are, and so does what the server says; what the bridge adds
//! is the headers, which are asked of the app whenever the server wants others, so no agent has a
//! key.
//!
//! Rules:
//! - A request is sent a second time only when the server cannot have run it: no connection came
//!   about, it refused the headers, or it has forgotten the session. Each of these once. A stream
//!   that breaks off is taken up where it ended, where the server can do that, else the agent hears
//!   that it broke off: a second sending could do twice what the agent wanted once.
//! - Every request ends in one answer, unless the agent cancelled it.
//! - Every request has a connection of its own ([`MAX_CALLS`] at most, more wait): a long one holds
//!   up no other, and to cancel it is to cut its connection.
//! - What the server says is passed on to the agent, or left out; nothing in it is done here.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use trunkr_core::mcp_library::same_origin;

use crate::http::{
    Address, Answer, Body, Client, Events, Fault, Head, Mirrors, Wait, messages, mirrors,
    own_version,
};

/// How many requests are under way at a time.
const MAX_CALLS: usize = 32;
/// How many connections are kept for the next request.
const MAX_KEPT: usize = 4;
/// How long the server may take to open a session, and to take a message without an answer, with
/// every try and all that belongs to it.
const OPEN_LIMIT: Duration = Duration::from_secs(60);
const TELL_LIMIT: Duration = Duration::from_secs(30);
/// How long to wait before a server that could not be reached is tried once more.
const PAUSE: Duration = Duration::from_millis(500);
/// How long to wait before a stream is taken up again, unless the server says how long, and at most.
const RESUME: Duration = Duration::from_secs(1);
const RESUME_MOST: Duration = Duration::from_secs(30);
const RESUME_LEAST: Duration = Duration::from_millis(100);
/// How often in a row that may fail, or bring nothing.
const RESUMES: u32 = 5;
/// How long the stream of the server's own messages may say nothing before it is opened anew: a
/// connection may be gone without either side having heard of it.
const QUIET: Duration = Duration::from_secs(300);
/// How long what is under way has once the agent is gone, and then the server to hear that.
const GRACE: Duration = Duration::from_secs(1);
/// What the agent hears where only the app could get another token, and is not there.
const CLOSED: &str = "Open Trunkr: the sign-in has to be renewed";
const END_LIMIT: Duration = Duration::from_secs(2);

/// The app, as the bridge asks it.
pub trait App: Send + Sync {
    /// The address and its headers as they are now, other ones where the server has `refused`
    /// these. `None`: the app cannot be asked; an error is the line that says why the server is not
    /// the agent's any more.
    fn ask(&self, refused: Option<&Address>) -> Result<Option<Address>, String>;
    /// The server could not be reached, or opened no session: for its row in the Library.
    fn failed(&self, why: &str);
}

/// What belongs to one message on its way: its connection, which another thread can cut.
#[derive(Default)]
struct Flight {
    state: Mutex<Way>,
    moved: Condvar,
}

#[derive(Default)]
enum Way {
    #[default]
    Idle,
    On(Client),
    Cut,
}

impl Flight {
    /// From here on `client` is what is cut; an error once it is cut already.
    fn on(&self, client: &Client) -> Result<(), Fault> {
        let mut way = lock(&self.state);
        if matches!(*way, Way::Cut) {
            return Err(Fault::Broken("Cancelled".into()));
        }
        *way = Way::On(client.clone());
        Ok(())
    }

    /// The connection may go to another message; false once it was cut.
    fn off(&self) -> bool {
        let mut way = lock(&self.state);
        let whole = !matches!(*way, Way::Cut);
        if whole {
            *way = Way::Idle;
        }
        whole
    }

    fn cut(&self) {
        if let Way::On(client) = std::mem::replace(&mut *lock(&self.state), Way::Cut) {
            client.cut();
        }
        self.moved.notify_all();
    }

    /// Waits; false once it is cut.
    fn pause(&self, time: Duration) -> bool {
        let way = lock(&self.state);
        let whole = |way: &mut Way| !matches!(way, Way::Cut);
        let (_way, over) =
            self.moved.wait_timeout_while(way, time, whole).unwrap_or_else(PoisonError::into_inner);
        over.timed_out()
    }
}

/// How a message goes out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// It opens a session.
    Open,
    /// It is one of the session.
    OfSession,
    /// It says its version itself, and there is no session.
    Alone,
}

/// One message of the agent.
struct Sent {
    line: String,
    message: Value,
    kind: Kind,
}

impl Sent {
    fn new(line: String, message: Value) -> Sent {
        let kind = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => Kind::Open,
            _ if own_version(&message).is_some() => Kind::Alone,
            _ => Kind::OfSession,
        };
        Sent { line, message, kind }
    }

    fn method(&self) -> &str {
        self.message.get("method").and_then(Value::as_str).unwrap_or_default()
    }

    /// Its id, where it is a request.
    fn id(&self) -> Option<&Value> {
        self.message.get("method")?;
        self.message.get("id").filter(|id| !id.is_null())
    }

    /// Whether what comes after it is of the session it opens, and waits for that.
    fn opens(&self) -> bool {
        self.id().is_some() && self.kind == Kind::Open
            || self.method() == "notifications/initialized"
    }

    /// The request it cancels, as its id's text.
    fn cancels(&self) -> Option<String> {
        let params = self.message.get("params").filter(|_| self.method() == CANCELLED)?;
        params.get("requestId").map(Value::to_string)
    }
}

const CANCELLED: &str = "notifications/cancelled";

#[derive(Clone, Default)]
struct Session {
    id: Option<String>,
    version: Option<String>,
}

struct State {
    address: Address,
    /// How often the address or its headers changed.
    changes: u64,
    session: Option<Session>,
    /// How many sessions there were.
    sessions: u64,
    /// The agent's `initialize`, for another session.
    hello: Option<Arc<Sent>>,
    /// The agent said that it is ready.
    ready: bool,
    /// While its session is being opened: what the agent says meanwhile, in its order.
    held: Option<VecDeque<Sent>>,
    /// Hears what the server says by itself.
    ear: Option<Arc<Flight>>,
    mirrors: Mirrors,
    kept: Vec<Client>,
    /// The requests without an answer yet, by their id's text.
    flights: HashMap<String, Arc<Flight>>,
    waiting: VecDeque<(Sent, Arc<Flight>)>,
    calls: usize,
    /// The agent's other messages that are not sent yet.
    telling: usize,
}

/// Where and how a message goes out, as things stood then.
struct Place {
    address: Address,
    head: Head,
    changes: u64,
    sessions: u64,
}

/// What asking the app for the address and its headers came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Renewed {
    /// They are others than before.
    Others,
    Same,
    /// The app cannot be asked.
    Unasked,
}

/// What was tried for a message already.
#[derive(Default)]
struct Tried {
    reached: bool,
    asked: bool,
    opened: bool,
}

/// The answer to a request.
struct Got {
    line: String,
    message: Value,
    session: Option<String>,
}

struct Bridge {
    app: Box<dyn App>,
    out: Mutex<Box<dyn Write + Send>>,
    state: Mutex<State>,
    /// Told when a message is done.
    done: Condvar,
    /// Held by whoever asks the app or opens a session anew, so that several calls that fail alike
    /// do it once.
    renewing: Mutex<()>,
    told: AtomicBool,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long there is until `until`, which is never no time at all: ureq takes that for no limit.
fn left(until: Option<Instant>) -> Option<Duration> {
    let left = |until: Instant| until.saturating_duration_since(Instant::now());
    until.map(|until| left(until).max(Duration::from_millis(1)))
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_millis().try_into().unwrap_or(u64::MAX)
}

/// Passes on what the agent says in `input` to the server at `address`, and its answers to `output`,
/// until the agent closes it.
pub fn run(
    address: Address,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
    app: impl App + 'static,
) {
    let state = State {
        address,
        changes: 0,
        session: None,
        sessions: 0,
        hello: None,
        ready: false,
        held: None,
        ear: None,
        mirrors: Mirrors::new(),
        kept: Vec::new(),
        flights: HashMap::new(),
        waiting: VecDeque::new(),
        calls: 0,
        telling: 0,
    };
    let bridge = Arc::new(Bridge {
        app: Box::new(app),
        out: Mutex::new(Box::new(output)),
        state: Mutex::new(state),
        done: Condvar::new(),
        renewing: Mutex::new(()),
        told: AtomicBool::new(false),
    });
    // What has no answer goes in order, beside the calls: the word that one is cancelled, an answer
    // to the server that a call waits for.
    let (tell, told) = mpsc::channel::<Sent>();
    let teller = Arc::new(Flight::default());
    let (of, flight) = (bridge.clone(), teller.clone());
    let started = thread::Builder::new().name("mcp-tell".into()).spawn(move || {
        for sent in told {
            of.tell(&sent, &flight);
            lock(&of.state).telling -= 1;
            of.done.notify_all();
        }
    });
    if started.is_err() {
        return;
    }
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
        let text = String::from_utf8_lossy(&line).into_owned();
        line.clear();
        if text.trim().is_empty() {
            continue;
        }
        let all = messages(&text);
        if all.is_empty() {
            let error = json!({"code": -32700, "message": "Parse error"});
            bridge.say(&json!({"jsonrpc": "2.0", "id": null, "error": error}).to_string());
        }
        for (line, message) in all {
            bridge.take(Sent::new(line, message), &tell);
        }
    }
    bridge.end(&teller);
}

impl Bridge {
    /// One message of the agent. Asks the server nothing here: the agent is heard all the time, also
    /// that it goes.
    fn take(self: &Arc<Self>, sent: Sent, tell: &mpsc::Sender<Sent>) {
        let mut state = lock(&self.state);
        // Not held back, as it may be what opens the session that is cancelled.
        let cuts = sent.cancels().is_some_and(|id| state.flights.contains_key(&id));
        match &mut state.held {
            Some(held) if !cuts => return held.push_back(sent),
            None if sent.opens() => state.held = Some([sent].into()),
            _ => {
                drop(state);
                return self.pass_on(sent, tell);
            }
        }
        drop(state);
        let (bridge, of) = (self.clone(), tell.clone());
        let open = move || bridge.open(&of);
        if thread::Builder::new().name("mcp-open".into()).spawn(open).is_err() {
            // Late rather than never.
            self.open(tell);
        }
    }

    /// Passes on what is held back, one after another, until nothing is.
    fn open(self: &Arc<Self>, tell: &mpsc::Sender<Sent>) {
        loop {
            let mut state = lock(&self.state);
            let Some(sent) = state.held.as_mut().and_then(VecDeque::pop_front) else {
                state.held = None;
                break;
            };
            drop(state);
            self.pass_on(sent, tell);
        }
        self.done.notify_all();
    }

    fn pass_on(self: &Arc<Self>, sent: Sent, tell: &mpsc::Sender<Sent>) {
        if let Some(id) = sent.id() {
            let (id, flight) = (id.to_string(), Arc::new(Flight::default()));
            lock(&self.state).flights.insert(id, flight.clone());
            if sent.kind == Kind::Open {
                self.answer(&sent, &flight);
                lock(&self.state).hello = Some(Arc::new(sent));
                return;
            }
            return self.start(sent, flight);
        }
        match sent.method() {
            "notifications/initialized" => {
                self.tell(&sent, &Flight::default());
                lock(&self.state).ready = true;
                self.hear();
            }
            CANCELLED => {
                let flight =
                    sent.cancels().and_then(|id| lock(&self.state).flights.get(&id).cloned());
                let Some(flight) = flight else { return };
                flight.cut();
                // Without a session the end of its connection says it.
                if lock(&self.state).session.is_some() {
                    self.pass(sent, tell);
                }
            }
            _ => self.pass(sent, tell),
        }
    }

    fn pass(&self, sent: Sent, tell: &mpsc::Sender<Sent>) {
        lock(&self.state).telling += 1;
        let _ = tell.send(sent);
    }

    /// Has a request sent, on a thread of its own while there are not too many.
    fn start(self: &Arc<Self>, sent: Sent, flight: Arc<Flight>) {
        let mut state = lock(&self.state);
        state.waiting.push_back((sent, flight));
        if state.calls >= MAX_CALLS {
            return;
        }
        state.calls += 1;
        drop(state);
        let bridge = self.clone();
        if thread::Builder::new().name("mcp-call".into()).spawn(move || bridge.work()).is_err() {
            // Late rather than never.
            self.work();
        }
    }

    /// Sends the requests that wait, one after another, until none does.
    fn work(self: &Arc<Self>) {
        loop {
            let mut state = lock(&self.state);
            let Some((sent, flight)) = state.waiting.pop_front() else {
                state.calls -= 1;
                break;
            };
            drop(state);
            self.answer(&sent, &flight);
        }
        self.done.notify_all();
    }

    /// Sends a request and tells the agent its answer, unless it was cancelled.
    fn answer(self: &Arc<Self>, sent: &Sent, flight: &Arc<Flight>) {
        let Some(id) = sent.id() else { return };
        let opens = sent.kind == Kind::Open;
        let mut failed = None;
        let line = match self.request(sent, flight, opens.then_some(OPEN_LIMIT), false) {
            Ok(got) => {
                if opens {
                    self.opened(&got);
                } else if sent.kind == Kind::Alone && sent.method() == "tools/list" {
                    let learned = mirrors(&got.message);
                    lock(&self.state).mirrors.extend(learned);
                }
                got.line
            }
            Err(fault) => {
                // A missing sign-in is no failure, and what the app said it knows.
                let known = matches!(fault, Fault::Unauthorized { .. } | Fault::Said(_));
                if matches!(fault, Fault::Unreached(_)) || opens && !known {
                    failed = Some(fault.line());
                }
                fault.answer(id)
            }
        };
        let whole = flight.off();
        let mut state = lock(&self.state);
        if state.flights.get(&id.to_string()).is_some_and(|f| Arc::ptr_eq(f, flight)) {
            state.flights.remove(&id.to_string());
        }
        drop(state);
        if !whole {
            return;
        }
        self.say(&line);
        if let Some(why) = failed.filter(|_| !self.told.swap(true, Ordering::Relaxed)) {
            self.app.failed(&why);
        }
    }

    /// One line to the agent.
    fn say(&self, line: &str) {
        let mut out = lock(&self.out);
        // An agent that hears nothing any more closes its end, which ends the bridge.
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }

    /// What the server says beside an answer: its questions and notifications. An answer to
    /// something else is one the agent has given up on.
    fn aside(&self, line: &str, message: &Value) {
        if message.get("method").is_some() {
            self.say(line);
        }
    }

    /// Sends a message without an answer. The agent cannot be told that it did not arrive.
    fn tell(self: &Arc<Self>, sent: &Sent, flight: &Flight) {
        let until = Some(Instant::now() + TELL_LIMIT);
        let Ok((client, place, answer)) = self.post(sent, flight, until, false) else { return };
        if let Body::Json(text) = &answer.body {
            messages(text).iter().for_each(|(line, message)| self.aside(line, message));
        }
        drop(answer);
        self.keep(client, &place, flight);
    }

    /// Sends a request and reads until its answer; `limit` is for all of that. `held`: this thread
    /// renews the session.
    fn request(
        self: &Arc<Self>,
        sent: &Sent,
        flight: &Flight,
        limit: Option<Duration>,
        held: bool,
    ) -> Result<Got, Fault> {
        let id = sent.id().unwrap_or(&Value::Null);
        let until = limit.map(|limit| Instant::now() + limit);
        let (client, mut place, answer) = self.post(sent, flight, until, held)?;
        let session = answer.session;
        // The answer in what the server said; the rest is passed on.
        let answered = |said: &str| {
            let mut got = None;
            for (line, mut message) in messages(said) {
                let to = message.get("id").unwrap_or(&Value::Null);
                // Its error for a message it could not read has no id.
                let unread = to.is_null() && message.get("error").is_some();
                if message.get("method").is_some() || !(to == id || unread) {
                    self.aside(&line, &message);
                    continue;
                }
                let line = match to == id {
                    true => line,
                    false => {
                        message["id"] = id.clone();
                        message.to_string()
                    }
                };
                got = Some(Got { line, message, session: session.clone() });
            }
            got
        };
        let mut stream = match answer.body {
            Body::Nothing => return Err(Fault::Broken("The server gave no answer".into())),
            Body::Json(text) => {
                self.keep(client, &place, flight);
                let unread = || Fault::Broken("The server's answer cannot be read".into());
                return answered(&text).ok_or_else(unread);
            }
            Body::Events(events) => events,
        };
        if place.head.session.is_none() {
            place.head.session = session.clone();
        }
        let mut failed = 0;
        loop {
            let (began, last) = (Instant::now(), stream.last.clone());
            let mut heard = false;
            for said in stream.by_ref() {
                heard = true;
                if let Some(got) = answered(&said) {
                    return Ok(got);
                }
            }
            // Another place to go on from is something too: the server only wants to be left alone.
            heard |= stream.last != last;
            failed = if heard || began.elapsed() >= RESUME_MOST { 0 } else { failed + 1 };
            let rest = match sent.kind {
                Kind::Alone => None,
                _ => self.resume(&stream, &client, &place, flight, &mut failed, until),
            };
            stream = rest.ok_or_else(|| Fault::Broken("The server's answer broke off".into()))?;
        }
    }

    /// The rest of a stream that ended before its answer; `None`: the server does not keep it, or
    /// has `failed` too often in a row.
    fn resume(
        &self,
        ended: &Events,
        client: &Client,
        place: &Place,
        flight: &Flight,
        failed: &mut u32,
        until: Option<Instant>,
    ) -> Option<Events> {
        let last = ended.last.clone()?;
        let wait = ended.retry.unwrap_or(RESUME).clamp(RESUME_LEAST, RESUME_MOST);
        while *failed < RESUMES {
            let over = until.is_some_and(|until| until <= Instant::now() + wait);
            if over || !flight.pause(wait) {
                return None;
            }
            let time = Wait { limit: left(until), quiet: None };
            match client.listen(&place.address, &place.head, Some(&last), time) {
                Ok(mut rest) => {
                    // Until it says others.
                    (rest.last, rest.retry) = (Some(last), ended.retry);
                    return Some(rest);
                }
                Err(Fault::Unreached(_) | Fault::Broken(_)) => *failed += 1,
                Err(_) => return None,
            }
        }
        None
    }

    /// Sends a message, once more where the server cannot have run it.
    fn post(
        self: &Arc<Self>,
        sent: &Sent,
        flight: &Flight,
        until: Option<Instant>,
        held: bool,
    ) -> Result<(Client, Place, Answer), Fault> {
        let mut tried = Tried::default();
        loop {
            let place = self.place(sent, flight, held)?;
            let client = lock(&self.state).kept.pop();
            let client = client.unwrap_or_else(|| Client::new(&place.address.url));
            flight.on(&client)?;
            match client.post(&place.address, &place.head, &sent.line, left(until)) {
                Ok(answer) => return Ok((client, place, answer)),
                Err(fault) => {
                    self.keep(client, &place, flight);
                    self.mend(fault, &place, &mut tried, flight, held)?;
                }
            }
        }
    }

    /// Whether `fault` is mended, and the message may go out again; else the fault.
    fn mend(
        self: &Arc<Self>,
        fault: Fault,
        place: &Place,
        tried: &mut Tried,
        flight: &Flight,
        held: bool,
    ) -> Result<(), Fault> {
        match &fault {
            Fault::Unreached(_) if !std::mem::replace(&mut tried.reached, true) => {
                if !flight.pause(PAUSE) {
                    return Err(fault);
                }
                self.renew(place.changes, held, None)?;
                Ok(())
            }
            Fault::Unauthorized { .. } if !std::mem::replace(&mut tried.asked, true) => {
                match self.renew(place.changes, held, Some(&place.address))? {
                    Renewed::Others => Ok(()),
                    // The sign-in may be as good as ever.
                    Renewed::Unasked if place.address.until.is_some() => {
                        Err(Fault::Said(CLOSED.into()))
                    }
                    _ => Err(fault),
                }
            }
            Fault::NoSession if !held && !std::mem::replace(&mut tried.opened, true) => {
                self.reopen(place.sessions, flight)
            }
            _ => Err(fault),
        }
    }

    /// Where a message goes now, and with which headers.
    fn place(self: &Arc<Self>, sent: &Sent, flight: &Flight, held: bool) -> Result<Place, Fault> {
        let (over, changes) = {
            let state = lock(&self.state);
            (state.address.until.is_some_and(|until| until <= now()), state.changes)
        };
        if over {
            self.renew(changes, held, None)?;
        }
        if sent.kind == Kind::OfSession && !held {
            let state = lock(&self.state);
            let closed = state.session.is_none() && state.hello.is_some();
            drop(state);
            if closed {
                self.reopen(u64::MAX, flight)?;
            }
        }
        let state = lock(&self.state);
        let head = match sent.kind {
            Kind::Open => Head::default(),
            Kind::Alone => Head::of(&sent.message, &state.mirrors).unwrap_or_default(),
            Kind::OfSession => {
                let session = state.session.clone().unwrap_or_default();
                Head { session: session.id, version: session.version, mirrored: Vec::new() }
            }
        };
        let (changes, sessions) = (state.changes, state.sessions);
        Ok(Place { address: state.address.clone(), head, changes, sessions })
    }

    /// Asks the app for the address and its headers, unless another call did since `changes`.
    /// `refused`: the ones the server did not take.
    fn renew(
        self: &Arc<Self>,
        changes: u64,
        held: bool,
        refused: Option<&Address>,
    ) -> Result<Renewed, Fault> {
        let _renewing = (!held).then(|| lock(&self.renewing));
        if lock(&self.state).changes != changes {
            return Ok(Renewed::Others);
        }
        let Some(new) = self.app.ask(refused).map_err(Fault::Said)? else {
            return Ok(Renewed::Unasked);
        };
        let mut state = lock(&self.state);
        let old = std::mem::replace(&mut state.address, new);
        let moved = old.url != state.address.url;
        if !moved && old.headers == state.address.headers {
            return Ok(Renewed::Same);
        }
        state.changes += 1;
        if moved {
            // The session was with the server that was there.
            state.session = None;
            state.kept.clear();
        }
        let deaf = !moved && state.ready && state.session.is_some() && state.ear.is_none();
        drop(state);
        if deaf {
            self.hear();
        }
        Ok(Renewed::Others)
    }

    /// Opens a session anew with the agent's own words, unless there is another than number `gone`
    /// by now.
    fn reopen(self: &Arc<Self>, gone: u64, flight: &Flight) -> Result<(), Fault> {
        let _renewing = lock(&self.renewing);
        let state = lock(&self.state);
        if state.session.is_some() && state.sessions != gone {
            return Ok(());
        }
        let (hello, ready) = (state.hello.clone(), state.ready);
        drop(state);
        let hello = hello.ok_or(Fault::NoSession)?;
        let got = self.request(&hello, flight, Some(OPEN_LIMIT), true)?;
        if got.message.get("result").is_none() {
            return Err(Fault::NoSession);
        }
        self.opened(&got);
        if ready {
            let line = trunkr_core::mcp_probe::INITIALIZED;
            let message = serde_json::from_str(line).unwrap_or_default();
            let sent = Sent::new(line.into(), message);
            self.post(&sent, flight, Some(Instant::now() + TELL_LIMIT), true)?;
            self.hear();
        }
        Ok(())
    }

    /// The server's answer to `initialize`: the session it opened.
    fn opened(&self, got: &Got) {
        let Some(result) = got.message.get("result") else { return };
        let version = result.get("protocolVersion").and_then(Value::as_str).map(str::to_owned);
        let mut state = lock(&self.state);
        state.session = Some(Session { id: got.session.clone(), version });
        state.sessions += 1;
    }

    /// Keeps the connection of a message that is done, for the next one.
    fn keep(&self, client: Client, place: &Place, flight: &Flight) {
        let mut state = lock(&self.state);
        let here = same_origin(&state.address.url, &place.address.url);
        if flight.off() && here && state.kept.len() < MAX_KEPT {
            state.kept.push(client);
        }
    }

    /// Hears what the server says by itself in this session, on a thread of its own, until the
    /// server has no such stream.
    fn hear(self: &Arc<Self>) {
        let flight = Arc::new(Flight::default());
        let mut state = lock(&self.state);
        let Some(session) = state.session.clone() else { return };
        if let Some(before) = state.ear.replace(flight.clone()) {
            before.cut();
        }
        let address = state.address.clone();
        drop(state);
        let head = Head { session: session.id, version: session.version, mirrored: Vec::new() };
        let bridge = self.clone();
        let listen = move || {
            bridge.listen(&address, &head, &flight);
            let mut state = lock(&bridge.state);
            if state.ear.as_ref().is_some_and(|ear| Arc::ptr_eq(ear, &flight)) {
                state.ear = None;
            }
        };
        let _ = thread::Builder::new().name("mcp-hear".into()).spawn(listen);
    }

    fn listen(&self, address: &Address, head: &Head, flight: &Flight) {
        let client = Client::new(&address.url);
        let (mut last, mut retry, mut failed) = (None::<String>, None, 0);
        while failed < RESUMES && flight.on(&client).is_ok() {
            let began = Instant::now();
            let mut heard = false;
            let wait = Wait { limit: None, quiet: Some(QUIET) };
            match client.listen(address, head, last.as_deref(), wait) {
                Ok(mut events) => {
                    for said in events.by_ref() {
                        heard = true;
                        messages(&said).iter().for_each(|(line, m)| self.aside(line, m));
                    }
                    last = events.last.or(last);
                    retry = events.retry.or(retry);
                }
                Err(Fault::Unreached(_) | Fault::Broken(_)) => {}
                // It has none, or wants another session or sign-in, which the next call finds out.
                Err(_) => return,
            }
            failed = if heard || began.elapsed() >= RESUME_MOST { 0 } else { failed + 1 };
            if !flight.pause(retry.unwrap_or(RESUME).clamp(RESUME_LEAST, RESUME_MOST)) {
                return;
            }
        }
    }

    /// The agent is gone: what is under way has a moment, then the session ends.
    fn end(&self, teller: &Flight) {
        let mut state = lock(&self.state);
        let opening = |state: &mut State| state.held.is_some();
        let calling = |state: &mut State| state.calls + state.telling > 0;
        for busy in [opening as fn(&mut State) -> bool, calling] {
            let waited = self.done.wait_timeout_while(state, GRACE, busy);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        if let Some(held) = &mut state.held {
            held.clear();
        }
        let flights = std::mem::take(&mut state.flights);
        let ear = state.ear.take();
        let (address, session) = (state.address.clone(), state.session.take());
        drop(state);
        teller.cut();
        flights.values().chain(&ear).for_each(|flight| flight.cut());
        if let Some(Session { id: Some(id), version }) = session {
            let head = Head { session: Some(id), version, mirrored: Vec::new() };
            Client::new(&address.url).end(&address, &head, END_LIMIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, PipeWriter, pipe};
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;
    use crate::testing::{Asked, Reply, Server};

    const WAIT: Duration = Duration::from_secs(20);

    fn at(url: String, key: &str) -> Address {
        Address { url, headers: vec![("X-Key".into(), key.into())], until: None }
    }

    /// The app: what it says each time it is asked, in turn, and what it was told.
    struct Told {
        next: Mutex<VecDeque<Result<Option<Address>, String>>>,
        failed: Sender<String>,
        /// The keys it heard were refused, "" where none was.
        refused: Arc<Mutex<Vec<String>>>,
    }

    impl App for Told {
        fn ask(&self, refused: Option<&Address>) -> Result<Option<Address>, String> {
            let key = refused.map(|address| address.headers[0].1.clone());
            lock(&self.refused).push(key.unwrap_or_default());
            lock(&self.next).pop_front().expect("the app was asked once too often")
        }

        fn failed(&self, why: &str) {
            let _ = self.failed.send(why.to_owned());
        }
    }

    struct Lines(Sender<String>, Vec<u8>);

    impl Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1.extend_from_slice(bytes);
            while let Some(end) = self.1.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.1.drain(..=end).collect();
                let _ = self.0.send(String::from_utf8(line).unwrap().trim_end().to_owned());
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// An agent on the bridge.
    struct Agent {
        to: Option<PipeWriter>,
        hears: Receiver<String>,
        failed: Receiver<String>,
        refused: Arc<Mutex<Vec<String>>>,
        bridge: Option<thread::JoinHandle<()>>,
    }

    impl Agent {
        fn new(address: Address, app: Vec<Result<Option<Address>, String>>) -> Agent {
            let ((read, to), (said, hears), (tx, failed)) = (pipe().unwrap(), channel(), channel());
            let refused = Arc::default();
            let app =
                Told { next: Mutex::new(app.into()), failed: tx, refused: Arc::clone(&refused) };
            let output = Lines(said, Vec::new());
            let bridge = thread::spawn(move || run(address, BufReader::new(read), output, app));
            Agent { to: Some(to), hears, failed, refused, bridge: Some(bridge) }
        }

        fn say(&mut self, line: &str) {
            writeln!(self.to.as_mut().unwrap(), "{line}").unwrap();
        }

        fn hears(&self) -> Value {
            serde_json::from_str(&self.hears.recv_timeout(WAIT).expect("nothing came")).unwrap()
        }

        /// Says it, and what it hears next.
        fn ask(&mut self, line: &str) -> Value {
            self.say(line);
            self.hears()
        }

        fn hello(&mut self) {
            assert_eq!(self.ask(HELLO)["result"]["protocolVersion"], "2025-06-18");
            self.say(trunkr_core::mcp_probe::INITIALIZED);
        }

        /// It goes: what is left for it to hear once the bridge has ended.
        fn go(&mut self) -> Vec<String> {
            drop(self.to.take());
            self.bridge.take().unwrap().join().unwrap();
            self.hears.try_iter().collect()
        }
    }

    const HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
    const CALL: &str = r#"{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{"name":"a"}}"#;

    /// Opens session `id`; true once it did so for `asked`, or had only to be told something.
    fn opens(asked: &Asked, reply: &mut Reply, id: &str) -> bool {
        let session = format!("mcp-session-id: {id}\r\n");
        match (&*asked.method, &*asked.says()) {
            ("GET", _) => reply.status(405),
            ("DELETE", _) | (_, "notifications/initialized") => reply.status(202),
            (_, "initialize") => {
                reply.result(&session, &asked.id(), r#"{"protocolVersion":"2025-06-18"}"#);
            }
            _ => return false,
        }
        true
    }

    fn calls(server: &Server) -> Vec<Asked> {
        server.asked().into_iter().filter(|asked| asked.says() == "tools/call").collect()
    }

    #[test]
    fn an_agent_speaks_to_the_server_in_its_session_with_the_stored_key() {
        let server = Server::start(|asked, reply| {
            if asked.method == "GET" {
                reply.stream();
                reply.event("data: {\"jsonrpc\":\"2.0\",\"id\":5,\n: more\ndata: \"method\":\"roots/list\"}");
                reply.until_gone();
            } else if !opens(asked, reply, "s1") {
                match asked.says().as_str() {
                    "tools/list" => reply.result("", &asked.id(), "{\r\n\"tools\": [ ]}"),
                    "tools/call" => {
                        reply.stream();
                        reply.event(r#"data: {"jsonrpc":"2.0","method":"notifications/progress"}"#);
                        reply.event(r#"data: {"jsonrpc":"2.0","id":"c","result":{"n":1.50}}"#);
                        reply.end();
                    }
                    _ => reply.status(202),
                }
            }
        });
        let mut agent = Agent::new(at(server.url(), "k1"), Vec::new());
        agent.hello();
        assert_eq!(agent.hears()["method"], "roots/list", "what the server says by itself");
        agent.say(r#"{"jsonrpc":"2.0","id":5,"result":{"roots":[]}}"#);
        let listed = agent.ask(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        assert_eq!(listed, json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}}));
        assert_eq!(agent.ask(CALL)["method"], "notifications/progress");
        let line = agent.hears.recv_timeout(WAIT).unwrap();
        assert_eq!(line, r#"{"jsonrpc":"2.0","id":"c","result":{"n":1.50}}"#, "word for word");
        assert_eq!(agent.ask("{nothing")["error"]["code"], -32700);
        assert!(agent.go().is_empty());
        let asked = server.asked();
        assert!(asked.iter().all(|asked| asked.header("x-key") == Some("k1")));
        let in_session = |asked: &&Asked| asked.header("mcp-session-id") == Some("s1");
        assert_eq!(asked.iter().filter(in_session).count(), asked.len() - 1, "all but the first");
        assert!(asked.iter().any(|asked| asked.body.contains("roots")), "the agent's answer");
        assert!(asked.iter().any(|asked| asked.method == "DELETE"), "the session ends");
        assert!(agent.failed.try_recv().is_err());
    }

    /// A cancelled call is cut off, has no answer, and holds up nothing.
    #[test]
    fn a_long_call_is_cancelled_beside_others() {
        let (cut, was_cut) = channel();
        let cut = Mutex::new(cut);
        let server = Server::start(move |asked, reply| {
            if !opens(asked, reply, "s1") {
                match &*asked.says() {
                    "tools/call" => {
                        // The cancel is sent once this has come.
                        reply.stream();
                        reply.event(r#"data: {"jsonrpc":"2.0","method":"notifications/progress"}"#);
                        let _ = lock(&cut).send(reply.until_gone());
                    }
                    "ping" => reply.result("", &asked.id(), "{}"),
                    _ => reply.status(202),
                }
            }
        });
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.hello();
        assert_eq!(agent.ask(CALL)["method"], "notifications/progress");
        assert_eq!(agent.ask(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#)["id"], 2);
        agent.say(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"c"}}"#,
        );
        assert_eq!(was_cut.recv_timeout(WAIT), Ok(true), "its connection ends");
        assert_eq!(agent.ask(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#)["id"], 3);
        assert!(agent.go().is_empty(), "a cancelled call has no answer");
        assert!(server.asked().iter().any(|asked| asked.says() == "notifications/cancelled"));
    }

    /// Headers that are refused are asked for anew, once; the same ones again are the end of it.
    #[test]
    fn a_refused_key_is_asked_for_once_more() {
        let server = Server::start(|asked, reply| match asked.header("x-key") {
            Some("new") if opens(asked, reply, "s1") => {}
            Some("new") => reply.result("", &asked.id(), "{}"),
            _ => reply.status(401),
        });
        let app = vec![Ok(Some(at(server.url(), "new")))];
        let mut agent = Agent::new(at(server.url(), "old"), app);
        agent.hello();
        assert_eq!(agent.ask(CALL)["id"], "c");
        agent.go();
        // The app hears which one, so that it hands out no other than that once more.
        assert_eq!(*lock(&agent.refused), ["old"]);
        let app = vec![Ok(Some(at(server.url(), "old"))), Err("Switched off".into())];
        let mut agent = Agent::new(at(server.url(), "old"), app);
        let refused = agent.ask(HELLO);
        assert_eq!(refused["id"], 0);
        let line = "The server refuses its stored key or sign-in: see Trunkr's Library";
        assert_eq!(refused["error"]["message"], line);
        assert_eq!(agent.ask(HELLO)["error"]["message"], "Switched off");
        agent.go();
        assert!(agent.failed.try_recv().is_err(), "a missing sign-in is no failure");
    }

    /// Headers that end are asked for before the server is.
    #[test]
    fn headers_that_have_ended_are_not_sent() {
        let server = Server::start(|asked, reply| {
            if !opens(asked, reply, "s1") {
                reply.result("", &asked.id(), "{}");
            }
        });
        let old = Address { until: Some(now() - 1), ..at(server.url(), "old") };
        let new = Address { until: Some(now() + 3_600_000), ..at(server.url(), "new") };
        let mut agent = Agent::new(old, vec![Ok(Some(new))]);
        agent.hello();
        agent.ask(CALL);
        agent.go();
        assert!(server.asked().iter().all(|asked| asked.header("x-key") == Some("new")));
    }

    /// A server that has forgotten the session gets another one, once for all calls that find out.
    #[test]
    fn a_lost_session_is_opened_anew() {
        let opened = std::sync::atomic::AtomicUsize::new(0);
        let server = Server::start(move |asked, reply| {
            let at = opened.load(Ordering::SeqCst);
            if asked.says() == "initialize" {
                opened.store(at + 1, Ordering::SeqCst);
                opens(asked, reply, &format!("s{}", at + 1));
            } else if !opens(asked, reply, "") {
                match asked.header("mcp-session-id") {
                    Some("s2") => reply.result("", &asked.id(), "{}"),
                    _ => reply.status(404),
                }
            }
        });
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.hello();
        for id in 1..=5 {
            agent.say(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call"}}"#));
        }
        for _ in 1..=5 {
            assert!(agent.hears().get("result").is_some());
        }
        agent.go();
        let asked = server.asked();
        let said = |method: &str| asked.iter().filter(|asked| asked.says() == method).count();
        assert_eq!((said("initialize"), said("notifications/initialized")), (2, 2));
        assert!(asked.iter().filter(|asked| asked.says() == "initialize").all(|a| a.body == HELLO));
    }

    /// A call whose stream breaks off may have done its work: it is taken up again where the server
    /// keeps it, never sent a second time.
    #[test]
    fn a_broken_stream_is_taken_up_or_told_never_sent_again() {
        let server = Server::start(|asked, reply| {
            let more = asked.header("last-event-id").map(str::to_owned);
            if more.as_deref() == Some("e1") {
                reply.stream();
                reply.event("id: e2\ndata: {\"jsonrpc\":\"2.0\",\"id\":\"c\",\"result\":{}}");
                reply.end();
            } else if !opens(asked, reply, "s1") {
                reply.stream();
                if asked.id() == "\"c\"" {
                    reply.event("id: e1\nretry: 100\ndata:");
                }
            }
        });
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.hello();
        assert_eq!(agent.ask(CALL), json!({"jsonrpc": "2.0", "id": "c", "result": {}}));
        let broken = agent.ask(r#"{"jsonrpc":"2.0","id":8,"method":"tools/call"}"#);
        assert_eq!((&broken["id"], &broken["error"]["code"]), (&json!(8), &json!(-32000)));
        assert_eq!(broken["error"]["message"], "The server's answer broke off");
        agent.go();
        assert_eq!(calls(&server).len(), 2, "each once");
    }

    /// A server that takes a broken stream up again and says nothing on it, time after time, is given
    /// up as one that does not answer is; one that has more to say each time is heard to the end.
    #[test]
    fn a_stream_that_is_taken_up_in_vain_ends_the_call() {
        let server = Server::start(|asked, reply| {
            let event = |id: &str| format!("id: {id}\nretry: 100\ndata:");
            match asked.header("last-event-id") {
                // The server names another place to go on from, and only then the answer.
                Some("c8") => {
                    reply.stream();
                    reply.event("data: {\"jsonrpc\":\"2.0\",\"id\":\"c\",\"result\":{}}");
                }
                Some(last) if last.starts_with('c') => {
                    let next = last[1..].parse::<u32>().unwrap() + 1;
                    reply.stream();
                    reply.event(&event(&format!("c{next}")));
                }
                Some(_) => reply.stream(),
                None if opens(asked, reply, "s1") => return,
                None => {
                    reply.stream();
                    reply.event(&event(if asked.id() == "\"c\"" { "c1" } else { "e1" }));
                }
            }
            reply.end();
        });
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.hello();
        assert_eq!(agent.ask(CALL), json!({"jsonrpc": "2.0", "id": "c", "result": {}}));
        let broken = agent.ask(r#"{"jsonrpc":"2.0","id":8,"method":"tools/call"}"#);
        assert_eq!(broken["error"]["message"], "The server's answer broke off");
        agent.go();
        let resumed = |id: &str| {
            let of = |asked: &Asked| asked.header("last-event-id") == Some(id);
            server.asked().iter().filter(|asked| of(asked)).count()
        };
        assert_eq!(resumed("e1"), RESUMES as usize);
        assert_eq!(calls(&server).len(), 2, "each once");
    }

    /// While the server takes its time with the first message the agent is heard: what it says next
    /// waits, that it cancels or goes does not.
    #[test]
    fn an_agent_is_heard_while_its_session_is_being_opened() {
        let server = Server::start(|asked, reply| {
            if asked.says() == "initialize" && asked.id() == "0" {
                reply.until_gone();
            } else if !opens(asked, reply, "s1") {
                reply.result("", &asked.id(), "{}");
            }
        });
        let began = Instant::now();
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.say(HELLO);
        agent.say(CALL);
        assert!(agent.go().is_empty());
        assert!(calls(&server).is_empty(), "a call without its session");
        let said = || server.asked().iter().filter(|asked| asked.id() == "0").count();
        let before = said();
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        agent.say(HELLO);
        while said() == before {
            assert!(began.elapsed() < WAIT, "it was not asked");
            thread::sleep(Duration::from_millis(5));
        }
        agent.say(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":0}}"#,
        );
        assert_eq!(agent.ask(&HELLO.replace(r#""id":0"#, r#""id":1"#))["id"], 1);
        assert_eq!(agent.ask(CALL)["id"], "c");
        agent.go();
        assert!(began.elapsed() < WAIT, "it waited for the server");
    }

    /// Terminals run on while the app is closed: a token that ends then is no refused sign-in.
    #[test]
    fn a_token_that_ends_while_the_app_is_closed_says_so() {
        let server = Server::start(|_, reply| reply.status(401));
        let ended = Address { until: Some(now() - 1), ..at(server.url(), "old") };
        let mut agent = Agent::new(ended, vec![Ok(None), Ok(None)]);
        assert_eq!(agent.ask(HELLO)["error"]["message"], CLOSED);
        agent.go();
        assert!(agent.failed.try_recv().is_err(), "nothing is wrong with the server");
        // A key of the user's own is refused whoever is asked.
        let mut agent = Agent::new(at(server.url(), "old"), vec![Ok(None)]);
        let refused = Fault::Unauthorized { keyed: true }.line();
        assert_eq!(agent.ask(HELLO)["error"]["message"], refused);
        agent.go();
    }

    /// Nothing was sent where no connection came about: the app may know the address by now.
    #[test]
    fn a_server_that_is_not_there_is_asked_for_and_tried_once_more() {
        let gone = {
            let server = Server::start(|_, _| {});
            server.url()
        };
        let server = Server::start(|asked, reply| {
            opens(asked, reply, "s1");
        });
        let app = vec![Ok(Some(at(server.url(), "k")))];
        let mut agent = Agent::new(at(gone.clone(), "k"), app);
        agent.hello();
        agent.go();
        assert!(agent.failed.try_recv().is_err());
        let mut agent = Agent::new(at(gone, "k"), vec![Ok(None)]);
        assert_eq!(agent.ask(HELLO)["error"]["message"], "No connection to 127.0.0.1");
        assert_eq!(agent.failed.recv_timeout(WAIT).as_deref(), Ok("No connection to 127.0.0.1"));
        agent.go();
    }

    /// Since 2026-07-28 there is no session: a message says its version, and the end of its
    /// connection is the word that it is cancelled.
    #[test]
    fn a_message_that_stands_alone_has_no_session() {
        let (cut, was_cut) = channel();
        let cut = Mutex::new(cut);
        let server = Server::start(move |asked, reply| match &*asked.says() {
            "tools/list" => {
                let property = r#"{"type":"string","x-mcp-header":"Region"}"#;
                let schema = format!(r#"{{"properties":{{"region":{property}}}}}"#);
                let tools = format!(r#"{{"tools":[{{"name":"a","inputSchema":{schema}}}]}}"#);
                reply.result("", &asked.id(), &tools);
            }
            "tools/call" => {
                reply.stream();
                reply.event(r#"data: {"jsonrpc":"2.0","method":"notifications/progress"}"#);
                let _ = lock(&cut).send(reply.until_gone());
            }
            _ => reply.whole(
                404,
                "application/json",
                "",
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}"#,
            ),
        });
        let mut agent = Agent::new(at(server.url(), "k"), Vec::new());
        let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}"#;
        let ask = |id: u8, method: &str, more: &str| {
            let params = format!("{{{more}{meta}}}");
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
        };
        assert_eq!(agent.ask(&ask(1, "server/discover", ""))["error"]["code"], -32601);
        assert_eq!(agent.ask(&ask(2, "tools/list", ""))["id"], 2);
        let call = ask(3, "tools/call", r#""name":"a","arguments":{"region":"west"},"#);
        assert_eq!(agent.ask(&call)["method"], "notifications/progress");
        agent.say(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#,
        );
        assert_eq!(was_cut.recv_timeout(WAIT), Ok(true));
        assert!(agent.go().is_empty());
        let asked = server.asked();
        assert_eq!(
            asked.len(),
            3,
            "no session to open, to hear or to end, and no word of the cancel"
        );
        let call = &asked[2];
        assert_eq!(call.header("mcp-protocol-version"), Some("2026-07-28"));
        assert_eq!(
            (call.header("mcp-method"), call.header("mcp-name")),
            (Some("tools/call"), Some("a"))
        );
        assert_eq!(call.header("mcp-param-region"), Some("west"));
    }
}
