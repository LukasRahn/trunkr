//! The app's end of the connection: an ssh whose pipes the loop is behind.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::clock::epoch_now_ms;
use trunkr_core::port_forward::connected;
use trunkr_core::server_place::word;
use trunkr_process::read_lines;

use crate::answer::{Greeting, Reading, greeting};
use crate::{Failed, Output, Request, StartError, System};

/// How long a server may take from the login to the loop's first line.
const START: Duration = Duration::from_secs(20);
/// How often a program is told to stop, and how long it has for its answer each time: the loop gives
/// it three seconds itself, and does nothing about one that has not started yet.
const STOPS: usize = 3;
const GRACE: Duration = Duration::from_secs(2);
/// How long nothing may come of an output that is on its way.
const QUIET: Duration = Duration::from_secs(20);
/// How often a wait looks whether it was cancelled.
const LOOK: Duration = Duration::from_millis(20);
/// The stderr lines of ssh that are kept, and the characters of each.
const TAIL_LINES: usize = 40;
const LINE_CHARS: usize = 300;
/// After ssh ended, the last of its stderr is waited for this long at most.
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// How an ssh ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    /// Its exit code; -1 when a signal ended it.
    pub code: i64,
    /// The last lines it wrote to stderr.
    pub stderr: String,
    pub ran_ms: u64,
}

/// The process, and what it says besides the loop.
struct Ssh {
    child: Mutex<Child>,
    started: Instant,
    tail: Mutex<VecDeque<String>>,
    /// ssh said that the login went through, and when.
    login: Mutex<Option<Instant>>,
    stderr_done: AtomicBool,
    exited: Mutex<Option<(i64, Instant)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Ssh {
    /// Its end, once its stderr is read too: something it started may keep that pipe open, so not for
    /// long.
    fn ended(&self) -> Option<Ended> {
        let mut exited = lock(&self.exited);
        if exited.is_none() {
            let code = match lock(&self.child).try_wait() {
                Ok(None) => return None,
                Ok(Some(status)) => status.code().map_or(-1, i64::from),
                Err(_) => -1,
            };
            *exited = Some((code, Instant::now()));
        }
        let (code, at) = (*exited)?;
        if !self.stderr_done.load(Ordering::SeqCst) && at.elapsed() < STDERR_GRACE {
            return None;
        }
        let stderr = lock(&self.tail).iter().cloned().collect::<Vec<_>>().join("\n");
        let ran_ms = u64::try_from(at.duration_since(self.started).as_millis()).unwrap_or(u64::MAX);
        Some(Ended { code, stderr, ran_ms })
    }

    fn kill(&self) {
        let _ = lock(&self.child).kill();
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        let child = self.child.get_mut().unwrap_or_else(PoisonError::into_inner);
        let _ = child.kill();
        // Killed, so this returns at once; it reaps the process.
        let _ = child.wait();
    }
}

/// The two ends of the pipe: who has the turn uses them.
struct Line {
    out: Sender<Vec<u8>>,
    from: Receiver<Vec<u8>>,
    number: u64,
}

/// A server that is connected. Dropping it ends the connection, and with that the loop and what it
/// runs.
pub struct Runner {
    system: System,
    /// How many seconds the server's clock is ahead of this device's.
    ahead: i64,
    line: Mutex<Line>,
    /// Who waits, in order; the first has the turn.
    waits: Mutex<VecDeque<u64>>,
    moved: Condvar,
    tickets: AtomicU64,
    /// No request reaches the loop any more.
    over: AtomicBool,
    ssh: Arc<Ssh>,
}

/// One's place in the queue.
struct Turn<'a> {
    of: &'a Runner,
    ticket: u64,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.of.waits).retain(|ticket| *ticket != self.ticket);
        self.of.moved.notify_all();
    }
}

/// Why an answer did not come.
enum Missing {
    TimedOut,
    Cancelled,
    /// The connection is gone, or what came is no answer.
    Lost,
}

impl Runner {
    /// Waits for the loop behind the pipes of `child`, a started ssh that runs
    /// [`crate::loop_command`] with all three of its streams piped. `stop`: the caller gives up. The
    /// login has no limit here: ssh has its own, and somebody may be typing a password.
    pub fn start(mut child: Child, stop: &AtomicBool) -> Result<Runner, StartError> {
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let ssh = Arc::new(Ssh {
            child: Mutex::new(child),
            started: Instant::now(),
            tail: Mutex::default(),
            login: Mutex::default(),
            stderr_done: AtomicBool::new(false),
            exited: Mutex::default(),
        });
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            return Err(StartError::Ended(Ended { code: -1, ..Ended::default() }));
        };
        let heard = Arc::downgrade(&ssh);
        thread::spawn(move || {
            read_lines(stderr, |line| {
                let Some(ssh) = heard.upgrade() else { return false };
                if connected(&line) {
                    lock(&ssh.login).get_or_insert_with(Instant::now);
                }
                let mut tail = lock(&ssh.tail);
                if tail.len() == TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line.chars().take(LINE_CHARS).collect());
                true
            });
            if let Some(ssh) = heard.upgrade() {
                ssh.stderr_done.store(true, Ordering::SeqCst);
            }
        });
        let out = writer(stdin);
        let from = reader(stdout);
        let (system, time, rest) = Self::greet(&ssh, &from, stop)?;
        let now = i64::try_from(epoch_now_ms() / 1000).unwrap_or(i64::MAX);
        // The loop speaks when it is spoken to.
        if !rest.is_empty() {
            return Err(StartError::Silent);
        }
        Ok(Runner {
            system,
            ahead: time.map_or(0, |time| time.saturating_sub(now)),
            line: Mutex::new(Line { out, from, number: 0 }),
            waits: Mutex::default(),
            moved: Condvar::new(),
            tickets: AtomicU64::new(0),
            over: AtomicBool::new(false),
            ssh,
        })
    }

    /// Reads up to the loop's first line: the system and the time it says, and what came behind it.
    fn greet(
        ssh: &Ssh,
        from: &Receiver<Vec<u8>>,
        stop: &AtomicBool,
    ) -> Result<(System, Option<i64>, Vec<u8>), StartError> {
        let mut came = Vec::new();
        loop {
            match from.recv_timeout(LOOK) {
                Ok(bytes) => {
                    // Whoever hears the server is logged in, also with an ssh that does not say so.
                    lock(&ssh.login).get_or_insert_with(Instant::now);
                    came.extend_from_slice(&bytes);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => thread::sleep(LOOK),
            }
            match greeting(&came) {
                Some(Greeting::Ready(system, time, rest)) => return Ok((system, time, rest)),
                Some(Greeting::NoTemp) => return Err(StartError::NoTemp),
                Some(Greeting::Noise) => return Err(StartError::Silent),
                None => {}
            }
            if stop.load(Ordering::SeqCst) {
                return Err(StartError::Stopped);
            }
            if let Some(ended) = ssh.ended() {
                // ssh's own failures are 255, and any other code is that of what it ran.
                let own = matches!(ended.code, 255 | -1);
                return Err(if own { StartError::Ended(ended) } else { StartError::NoShell });
            }
            if lock(&ssh.login).is_some_and(|at| at.elapsed() > START) {
                return Err(StartError::Silent);
            }
        }
    }

    /// What the server runs on.
    pub fn system(&self) -> &System {
        &self.system
    }

    /// How many seconds the server's clock is ahead of this device's, less than none where it is
    /// behind. None too where the server did not say its time.
    pub fn ahead(&self) -> i64 {
        self.ahead
    }

    /// How the connection ended, once it did.
    pub fn ended(&self) -> Option<Ended> {
        self.ssh.ended()
    }

    /// Ends the connection. What runs answers [`Failed::Lost`].
    pub fn close(&self) {
        self.over.store(true, Ordering::SeqCst);
        self.ssh.kill();
    }

    /// Runs one program there and waits for it: one at a time, in the order they were asked for. One
    /// that is cancelled or runs past its limit is ended there; should that not work, the connection
    /// ends with it.
    pub fn run(&self, r: &Request) -> Result<Output, Failed> {
        let words = words(r).ok_or(Failed::NoFolder)?;
        let _turn = self.turn(r.cancelled)?;
        if self.over.load(Ordering::SeqCst) {
            return Err(Failed::Lost);
        }
        let mut line = lock(&self.line);
        line.number += 1;
        let mut reading = Reading::new(line.number, r.max_out);
        let request = format!("{} {words}\n", line.number).into_bytes();
        let sent = line.out.send(request).map_err(|_| Missing::Lost);
        let until = Instant::now() + r.limit;
        (r.begins)();
        let why = match sent.and_then(|()| self.wait(&line, &mut reading, until, r.cancelled)) {
            Ok(answer) => return answer,
            Err(Missing::TimedOut) => Failed::TimedOut,
            Err(Missing::Cancelled) => Failed::Cancelled,
            Err(Missing::Lost) => {
                self.close();
                return Err(Failed::Lost);
            }
        };
        for _ in 0..STOPS {
            let _ = line.out.send(b"stop\n".to_vec());
            match self.wait(&line, &mut reading, Instant::now() + GRACE, &|| false) {
                // It was done just then.
                Ok(Ok(out)) if out.code == 0 && why == Failed::TimedOut => return Ok(out),
                Ok(_) => return Err(why),
                Err(Missing::Lost) => break,
                Err(_) => {}
            }
        }
        self.close();
        Err(why)
    }

    /// Waits for the answer `reading` is for. Its output may take longer than `until`, as long as it
    /// keeps coming.
    fn wait(
        &self,
        line: &Line,
        reading: &mut Reading,
        mut until: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Result<Output, Failed>, Missing> {
        loop {
            if cancelled() {
                return Err(Missing::Cancelled);
            }
            match line.from.recv_timeout(LOOK) {
                Ok(bytes) => match reading.take(&bytes) {
                    Ok(Some(answer)) => return Ok(answer),
                    Ok(None) if reading.began() => until = until.max(Instant::now() + QUIET),
                    Ok(None) => {}
                    Err(_) => return Err(Missing::Lost),
                },
                // What ssh started for itself may keep the pipe open longer than it lives.
                Err(RecvTimeoutError::Timeout)
                    if self.over.load(Ordering::SeqCst) || self.ended().is_some() =>
                {
                    return Err(Missing::Lost);
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() >= until => {
                    return Err(Missing::TimedOut);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Missing::Lost),
            }
        }
    }

    fn turn(&self, cancelled: &dyn Fn() -> bool) -> Result<Turn<'_>, Failed> {
        let mut waits = lock(&self.waits);
        let ticket = self.tickets.fetch_add(1, Ordering::SeqCst);
        waits.push_back(ticket);
        let turn = Turn { of: self, ticket };
        loop {
            if cancelled() {
                // The turn's own end takes the lock.
                drop(waits);
                return Err(Failed::Cancelled);
            }
            if waits.front() == Some(&ticket) {
                return Ok(turn);
            }
            let woken = self.moved.wait_timeout(waits, LOOK);
            waits = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// The request as the loop reads it, without its number. `None` for one that names no whole folder,
/// or holds a NUL, which no argument can.
fn words(r: &Request) -> Option<String> {
    let env: Vec<String> = r.env.iter().map(|(name, value)| format!("{name}={value}")).collect();
    let texts = || env.iter().map(String::as_str).chain(r.args.iter().copied());
    if !r.folder.starts_with('/') || r.folder.contains('\0') || texts().any(|t| t.contains('\0')) {
        return None;
    }
    let of = |bytes: &[u8]| format!("_{}", word(bytes));
    let mut out = vec![
        r.max_out.to_string(),
        u8::from(r.tail).to_string(),
        r.stdin.map_or_else(|| "-".to_owned(), of),
        of(r.folder.as_bytes()),
        r.program.name().to_owned(),
        env.len().to_string(),
    ];
    out.extend(texts().map(|text| of(text.as_bytes())));
    Some(out.join(" "))
}

/// Writes on a thread of its own: a server that reads slowly must not hold a caller past its limit.
fn writer(mut stdin: ChildStdin) -> Sender<Vec<u8>> {
    let (out, waiting) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || {
        while let Ok(bytes) = waiting.recv() {
            if stdin.write_all(&bytes).and_then(|()| stdin.flush()).is_err() {
                break;
            }
        }
    });
    out
}

/// Reads on a thread of its own, never more ahead than a few pieces.
fn reader(mut stdout: ChildStdout) -> Receiver<Vec<u8>> {
    let (to, from): (SyncSender<Vec<u8>>, _) = mpsc::sync_channel(4);
    thread::spawn(move || {
        let mut buf = vec![0; 64 * 1024];
        while let Ok(n @ 1..) = stdout.read(&mut buf) {
            if to.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    from
}
