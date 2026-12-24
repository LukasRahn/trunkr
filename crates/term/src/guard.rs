//! An ssh pane's guards ([`SshGuards`]) on a live pty: fed the output on the reader thread and
//! the user's writes on the UI thread, with a thread of their own for the deadlines, so a stored
//! password is let go on time while the pane is silent. They write into the pty through the same
//! queue as everything else, never through the user's path, so their writes are not typing.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use manifold_core::ssh_guard::SshGuards;

use crate::pty::PtyWriter;

pub(crate) struct Guard {
    guards: Mutex<Option<SshGuards>>,
    changed: Condvar,
    /// Time 0 of the guards' clock: the spawn.
    origin: Instant,
    writer: PtyWriter,
    /// The output's last [`TAIL_CHARS`] characters, for the reason an ssh ended (`sshTail`).
    tail: Mutex<String>,
}

/// How much of an ssh pane's output is kept for its exit reason.
const TAIL_CHARS: usize = 2000;

impl Guard {
    /// `guards` were made at time 0, which is now. The deadline thread ends with them.
    pub(crate) fn start(guards: SshGuards, writer: PtyWriter) -> std::io::Result<Arc<Guard>> {
        let guard = Arc::new(Guard {
            guards: Mutex::new(Some(guards)),
            changed: Condvar::new(),
            origin: Instant::now(),
            writer,
            tail: Mutex::new(String::new()),
        });
        let timed = guard.clone();
        thread::Builder::new().name("ssh-guard".into()).spawn(move || timed.run_deadlines())?;
        Ok(guard)
    }

    fn now(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }

    /// Runs `f` on the guards while any are armed; drops them once nothing is.
    fn with(&self, f: impl FnOnce(&mut SshGuards, u64)) {
        let mut slot = self.guards.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(guards) = slot.as_mut() else { return };
        f(guards, self.now());
        if guards.is_idle() {
            *slot = None;
            self.changed.notify_all();
        }
    }

    /// A chunk of the pty's output, decoded: kept for the tail, and fed to the guards while any
    /// are armed.
    pub(crate) fn on_output(&self, text: &str) {
        {
            let mut tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
            tail.push_str(text);
            let over = tail.chars().count().saturating_sub(TAIL_CHARS);
            if over > 0 {
                let cut = tail.char_indices().nth(over).map_or(tail.len(), |(i, _)| i);
                tail.drain(..cut);
            }
        }
        self.with(|guards, now| {
            for write in guards.on_output(text, now) {
                let _ = self.writer.send(write.as_bytes().to_vec());
            }
        });
    }

    /// What the user wrote into the pty.
    pub(crate) fn on_user_input(&self, bytes: &[u8]) {
        self.with(|guards, now| guards.on_user_input(&String::from_utf8_lossy(bytes), now));
    }

    /// The pty is gone: nothing is answered or typed any more, and the password goes now.
    pub(crate) fn end(&self) {
        *self.guards.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.changed.notify_all();
    }

    /// Whether the init lines still wait for the login ([`SshGuards::init_pending`]).
    pub(crate) fn init_pending(&self) -> bool {
        let slot = self.guards.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref().is_some_and(SshGuards::init_pending)
    }

    pub(crate) fn tail(&self) -> String {
        self.tail.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    #[cfg(test)]
    pub(crate) fn armed(&self) -> bool {
        self.guards.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    fn run_deadlines(&self) {
        let mut slot = self.guards.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let Some(guards) = slot.as_mut() else { return };
            let now = self.now();
            guards.tick(now);
            let Some(due) = guards.next_deadline().filter(|_| !guards.is_idle()) else {
                *slot = None;
                return;
            };
            let wait = Duration::from_millis(due.saturating_sub(now).max(1));
            slot = self.changed.wait_timeout(slot, wait).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// Ends the guards when dropped: with its terminal, or with a spawn that failed half-way, so no
/// deadline thread holds a password for a pty that never came to be.
pub(crate) struct Ending(pub(crate) Option<Arc<Guard>>);

impl Drop for Ending {
    fn drop(&mut self) {
        if let Some(guard) = &self.0 {
            guard.end();
        }
    }
}

/// UTF-8 across chunk boundaries (node-pty's decoder): a character cut by a read is held back
/// until its rest arrives; bytes that are no UTF-8 become U+FFFD.
#[derive(Default)]
pub(crate) struct Utf8Chunks {
    held: Vec<u8>,
}

impl Utf8Chunks {
    pub(crate) fn decode(&mut self, bytes: &[u8]) -> String {
        self.held.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest: &[u8] = &self.held;
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    out.push_str(std::str::from_utf8(good).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{fffd}');
                            rest = &bad[n..];
                        }
                        // Cut off at the end: wait for the rest.
                        None => {
                            rest = bad;
                            break;
                        }
                    }
                }
            }
        }
        self.held = rest.to_vec();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{Guard, Utf8Chunks};
    use manifold_core::ssh_guard::{Route, SshGuards, init_steps};
    use std::sync::mpsc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    #[test]
    fn the_tail_keeps_the_last_2000_characters() {
        let (writer, _queued) = mpsc::channel();
        let guard = Guard::start(SshGuards::new(None, Vec::new(), 0), writer).expect("thread");
        guard.on_output(&"é".repeat(1500));
        guard.on_output(&"x".repeat(1000));
        let tail = guard.tail();
        assert_eq!(tail.chars().count(), 2000);
        assert!(tail.starts_with('é') && tail.ends_with('x'));
    }

    #[test]
    fn a_character_cut_by_a_read_waits_for_its_rest() {
        let mut d = Utf8Chunks::default();
        let euro = "€".as_bytes();
        assert_eq!(d.decode(&[b'a', euro[0]]), "a");
        assert_eq!(d.decode(&euro[1..]), "€");
        assert_eq!(d.decode(b"x\xffy"), "x\u{fffd}y");
    }

    #[test]
    fn the_guard_writes_its_answers_into_the_queue_and_ends_with_the_pty() {
        let (writer, queued) = mpsc::channel();
        let pw = Some((Zeroizing::new("pw".to_owned()), Route::direct(), None));
        let guard = Guard::start(SshGuards::new(pw, init_steps(Some("ls"), None), 0), writer)
            .expect("thread");
        guard.on_output("u@h's password: ");
        assert_eq!(queued.try_recv().unwrap(), b"pw\r");
        guard.on_output("u@h:~$ ");
        assert_eq!(queued.try_recv().unwrap(), b"ls\r");
        // Both done: dropped.
        assert!(!guard.armed());

        let (writer, queued) = mpsc::channel();
        let guard = Guard::start(SshGuards::new(None, init_steps(Some("ls"), None), 0), writer)
            .expect("thread");
        guard.end();
        guard.on_output("u@h:~$ ");
        assert!(queued.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(!guard.armed());
    }

    #[test]
    fn typing_is_fed_to_the_guards() {
        let (writer, queued) = mpsc::channel();
        let guard = Guard::start(SshGuards::new(None, init_steps(Some("ls"), None), 0), writer)
            .expect("thread");
        guard.on_user_input(b"\x1b[I");
        assert!(guard.armed());
        guard.on_user_input(b"x");
        assert!(!guard.armed());
        guard.on_output("u@h:~$ ");
        assert!(queued.try_recv().is_err());
    }
}
