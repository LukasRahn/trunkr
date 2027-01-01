//! A chat's agent in its holder: a program on pipes, without a terminal. Every line it says is kept
//! with what the app did in between ([`trunkr_holder::journal`]), so the next app can go on where the
//! last one stood, and its lines are taken in whether an app is there or not: it never waits for one.

use std::io;
use std::sync::Mutex;

use trunkr_core::clock::epoch_now_ms;
use trunkr_holder::journal::{Entry, Journal};
use trunkr_holder::wire::{self, Began, Done};
use trunkr_process::{Io, Launch, Running};

use crate::{CLOSE_WAIT, Holder, KEEP_ENDED, Queue, lock};

pub(crate) struct Chat {
    /// What the app that started it wrote down for the next one.
    began: String,
    /// `None` once the holder ended it.
    running: Mutex<Option<Running>>,
    talk: Mutex<Talk>,
    #[cfg(windows)]
    job: Job,
}

#[derive(Default)]
struct Talk {
    journal: Journal,
    /// The app that hears each line as it comes.
    app: Option<Queue>,
    /// It knows that the journal is gone.
    told_full: bool,
}

impl Talk {
    /// The app hears as soon as the next one could not go on with this agent.
    fn tell_full(&mut self, began: &str) {
        if self.told_full || !self.journal.full() {
            return;
        }
        self.told_full = true;
        if let Some(app) = &self.app {
            let began = Began { chat: began.to_owned(), whole: false };
            app.push(wire::BEGAN, &serde_json::to_vec(&began).unwrap_or_default());
        }
    }
}

impl Chat {
    pub(crate) fn start(
        began: String,
        launch: &Launch,
        cwd: &std::path::Path,
        env: &[(String, Option<String>)],
    ) -> io::Result<Chat> {
        // Before the program: what that starts is in the job as well, from its first moment.
        #[cfg(windows)]
        let job = Job::around_holder()?;
        // The holder leads a process group of its own, which passes Ctrl+C over, and so would every
        // program it starts.
        // SAFETY: a plain call that only takes this process' own mark away.
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0)
        };
        let running = trunkr_process::spawn(launch, cwd, env)?;
        Ok(Chat {
            began,
            running: Mutex::new(Some(running)),
            talk: Mutex::default(),
            #[cfg(windows)]
            job,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        lock(&self.running).as_ref().map_or(0, Running::pid)
    }

    /// Takes in what the agent says until it ended, and then waits for an app to hear that.
    pub(crate) fn listen(&self, holder: &Holder) {
        let events = lock(&self.running).as_ref().map(|running| running.events.clone());
        while let Some(Ok(io)) = events.as_ref().map(|events| events.recv_blocking()) {
            let (at, over) = (epoch_now_ms(), matches!(io, Io::Exited(_)));
            let mut talk = lock(&self.talk);
            let entry = match io {
                Io::Line(text) => Entry::Line { n: talk.journal.line(at, &text), at, text },
                Io::Exited(why) => {
                    talk.journal.ended(at, &why);
                    Entry::Ended { at, why }
                }
            };
            // One that is gone, or too far behind: the next one reads it all from the journal.
            if talk.app.as_ref().is_some_and(|app| !app.pieces(wire::SAYS, &entry.bytes())) {
                talk.app = None;
            }
            talk.tell_full(&self.began);
            if over {
                break;
            }
        }
        std::thread::sleep(KEEP_ENDED);
        holder.finish();
    }

    /// `app` hears all that was said, then each line as it comes.
    pub(crate) fn attach(&self, app: Queue) {
        let mut talk = lock(&self.talk);
        let end = talk.journal.end().cloned();
        let entries = talk.journal.whole();
        let began = Began { chat: self.began.clone(), whole: entries.is_some() };
        app.push(wire::BEGAN, &serde_json::to_vec(&began).unwrap_or_default());
        match entries {
            Some(all) => all.iter().for_each(|e| _ = app.pieces(wire::SAID, &e.bytes())),
            None => end.iter().for_each(|e| _ = app.pieces(wire::SAID, &e.bytes())),
        }
        app.push(wire::LIVE, &[]);
        talk.told_full = !began.whole;
        talk.app = Some(app);
    }

    pub(crate) fn detach(&self) {
        lock(&self.talk).app = None;
    }

    /// What the app did: written down and told the agent in one, so the two never differ.
    pub(crate) fn does(&self, bytes: &[u8]) {
        let Some(Done { note, lines, forget }) = Done::read(bytes) else { return };
        let mut talk = lock(&self.talk);
        forget.into_iter().for_each(|n| talk.journal.forget(n));
        if !note.is_empty() {
            talk.journal.did(note);
        }
        talk.tell_full(&self.began);
        if let Some(running) = lock(&self.running).as_ref() {
            lines.into_iter().for_each(|line| running.send(line));
        }
    }

    /// Ends the agent with all it started, and waits until it did.
    pub(crate) fn end(&self) {
        let Some(running) = lock(&self.running).take() else { return };
        let _ended = running.end(CLOSE_WAIT);
        #[cfg(windows)]
        if _ended {
            self.job.lets_go();
        }
    }
}

/// The holder and all that is started from here on end together, however the holder ends: an agent
/// on pipes has no console whose end would end it, and what npm puts on the `PATH` is a shell that
/// starts the agent. What asks for a job of its own gets out, as it does everywhere. Without it there
/// is no agent here: one that outlives its holder would hold its conversation unseen.
#[cfg(windows)]
struct Job(isize);

#[cfg(windows)]
impl Job {
    fn around_holder() -> io::Result<Job> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: plain calls on a handle made here, which stays open for the holder's life on
        // purpose and is not inheritable (no attributes): only the holder's end closes it.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(job as isize);
            if !job.limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
                || AssignProcessToJobObject(job.0 as _, GetCurrentProcess()) == 0
            {
                let why = io::Error::last_os_error();
                CloseHandle(job.0 as _);
                return Err(why);
            }
            Ok(job)
        }
    }

    /// The agent was ended with all it started: what is left is what it opened for the user, a
    /// browser or a document, and that stays open.
    fn lets_go(&self) {
        self.limits(0);
    }

    fn limits(&self, flags: u32) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        // SAFETY: a plain call on this job's handle; `limit` is valid for its size.
        unsafe {
            let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limit.BasicLimitInformation.LimitFlags = flags | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            let info = (&raw const limit).cast();
            SetInformationJobObject(self.0 as _, JobObjectExtendedLimitInformation, info, size) != 0
        }
    }
}
