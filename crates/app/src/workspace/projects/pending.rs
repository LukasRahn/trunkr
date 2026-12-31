//! What git makes for the sidebar and is not there yet: a row that says how far it is, and whose
//! menu cancels it. One that failed keeps its row, the way back to the dialog it came from.

use std::rc::Rc;
use std::sync::mpsc::{TryRecvError, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui::{App, Context, Window};
use trunkr_core::home::same_path;
use trunkr_core::projects::Project;
use trunkr_core::sftp::visible_name;
use trunkr_git::run::Watch;
use trunkr_git::service::Git;
use trunkr_sftp::engine::Engine;

use super::{WINDOWS, on_disk};
use crate::sftp::SftpEngine;
use crate::workspace::git::service_on;
use crate::workspace::titlebar::sftp_running;
use crate::workspace::{Message, Workspace};

/// How often a row asks how far its work is.
const LOOK: Duration = Duration::from_millis(200);
/// How long the end of the app waits for what it cancels to clear away what it made.
const QUIT_WAIT: Duration = Duration::from_secs(3);
const BROKE_OFF: &str = "It broke off. Try again";

/// What one kind of work is called.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::workspace) struct Words {
    /// "Cloning"
    pub doing: &'static str,
    /// "Not cloned"
    pub failed: &'static str,
    /// What a quit says of it.
    pub quit: &'static str,
}

/// Opens the dialog the work came from again, filled in; it gets the row's key and what went wrong.
type Again = Rc<dyn Fn(&mut Workspace, u64, &str, &mut Window, &mut Context<Workspace>)>;

/// Work to begin.
pub(in crate::workspace) struct Begin {
    pub name: String,
    /// The folder that will be there: one piece of work each.
    pub folder: String,
    /// The folder of the project it belongs to, and whose rows its row is among.
    pub project: Option<String>,
    pub words: &'static Words,
    /// How far it is, from the last line git wrote.
    pub percent: fn(&str) -> Option<u8>,
    pub again: Again,
}

/// A piece of work with its row.
pub(in crate::workspace) struct Pending {
    pub key: u64,
    pub begun: Begin,
    /// The last line git wrote, and how far that is.
    pub line: String,
    pub percent: Option<u8>,
    /// Why it failed, below the first line in git's own words. `None`: it runs.
    pub failed: Option<String>,
    /// The message that told of it.
    told: Option<u64>,
    watch: Watch,
    thread: Option<JoinHandle<()>>,
}

impl Pending {
    /// What stands at the end of its row.
    pub fn says(&self) -> String {
        match (&self.failed, self.percent) {
            (Some(_), _) => self.begun.words.failed.to_owned(),
            _ if self.watch.cancelled() => "Cancelling\u{2026}".to_owned(),
            (None, Some(percent)) => format!("{} {percent}%", self.begun.words.doing),
            (None, None) => format!("{}\u{2026}", self.begun.words.doing),
        }
    }

    /// Whether its row belongs among those of `project`.
    pub fn is_of(&self, project: &Project) -> bool {
        let own = self.begun.project.as_deref();
        own.is_some_and(|folder| same_path(folder, &project.folder, WINDOWS))
    }

    fn runs(&self) -> bool {
        self.failed.is_none()
    }
}

impl Workspace {
    fn pending(&mut self, key: u64) -> Option<&mut Pending> {
        self.projects.pending.iter_mut().find(|pending| pending.key == key)
    }

    /// Whether something is being made in `folder`.
    pub(in crate::workspace) fn is_pending(&self, folder: &str) -> bool {
        let here = |p: &Pending| p.runs() && same_path(&p.begun.folder, folder, WINDOWS);
        self.projects.pending.iter().any(here)
    }

    /// Runs `work` on a thread of its own, with a row meanwhile, then `done` with what it made. In
    /// a folder where something is made already nothing begins. Cancelled, the row goes; failed, it
    /// says so until the user tries again or removes it.
    pub(in crate::workspace) fn begin<T: Send + 'static>(
        &mut self,
        begin: Begin,
        work: impl FnOnce(&Git, &Watch) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pending(&begin.folder) {
            return;
        }
        let failed_there =
            |p: &&Pending| !p.runs() && same_path(&p.begun.folder, &begin.folder, WINDOWS);
        let failed = self.projects.pending.iter().find(failed_there).map(|p| p.key);
        if let Some(key) = failed {
            self.drop_pending(key, cx);
        }
        let projects = &mut self.projects;
        projects.last_pending += 1;
        let key = projects.last_pending;
        let (disk, _) = on_disk(&begin.folder);
        let (git, watch) = (service_on(&disk, cx), Watch::default());
        let (tell, told) = channel();
        let watched = watch.clone();
        // It can take an hour, which no thread of the shared pool should be gone for.
        let thread = thread::spawn(move || {
            let _ = tell.send(work(&git, &watched));
        });
        self.projects.pending.push(Pending {
            key,
            begun: begin,
            line: String::new(),
            percent: None,
            failed: None,
            told: None,
            watch,
            thread: Some(thread),
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let made = loop {
                cx.background_executor().timer(LOOK).await;
                match told.try_recv() {
                    Ok(made) => break made,
                    Err(TryRecvError::Disconnected) => break Err(BROKE_OFF.to_owned()),
                    Err(TryRecvError::Empty) => {}
                }
                if this.update(cx, |ws, cx| ws.look_at_pending(key, cx)).is_err() {
                    return;
                }
            };
            let mut end = Some(|ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(made) = ws.end_pending(key, made, cx) {
                    done(ws, made, window, cx);
                }
            });
            // In the window that asked, or in the other one where that closed meanwhile.
            let _ = cx.update(|window, cx| {
                this.update(cx, |ws, cx| end.take().map(|end| end(ws, window, cx)))
            });
            if let Some(end) = end {
                let _ = this.update_in(cx, end);
            }
        })
        .detach();
    }

    fn look_at_pending(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(pending) = self.pending(key) else { return };
        let line = pending.watch.line();
        if line == pending.line {
            return;
        }
        let said = pending.says();
        // Between two steps git says nothing of how far it is.
        pending.percent = (pending.begun.percent)(&line).or(pending.percent);
        pending.line = line;
        if pending.says() != said {
            cx.notify();
        }
    }

    /// The row goes, or says why nothing came of it.
    fn end_pending<T>(
        &mut self,
        key: u64,
        made: Result<T, String>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        cx.notify();
        let pending = self.pending(key)?;
        pending.thread = None;
        let why = match made {
            Err(why) if !pending.watch.cancelled() => why,
            made => {
                self.drop_pending(key, cx);
                return made.ok();
            }
        };
        let (name, failed) = (pending.begun.name.clone(), pending.begun.words.failed);
        pending.failed = Some(why.clone());
        let (why, more) = why.split_once('\n').unwrap_or((&why, ""));
        let message = Message::failed(name, format!("{failed}. {why}"));
        let message = if more.is_empty() { message } else { message.why(visible_name(more)) };
        let again = message.action("Try again", move |ws, w, cx| ws.retry_pending(key, w, cx));
        let told = self.put(again, cx);
        if let Some(pending) = self.pending(key) {
            pending.told = Some(told);
        }
        None
    }

    /// Ends the work; its row goes once it is over.
    pub(in crate::workspace) fn cancel_pending(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending(key) {
            pending.watch.cancel();
            cx.notify();
        }
    }

    /// The row goes, and with it the message that offers another try.
    pub(in crate::workspace) fn drop_pending(&mut self, key: u64, cx: &mut Context<Self>) {
        let told = self.pending(key).and_then(|pending| pending.told);
        self.projects.pending.retain(|pending| pending.key != key);
        if let Some(told) = told {
            self.take_message(told, cx);
        }
        cx.notify();
    }

    /// The dialog of failed work `key` again.
    pub(in crate::workspace) fn retry_pending(
        &mut self,
        key: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending(key) else { return };
        let Some(why) = pending.failed.clone() else { return };
        let again = pending.begun.again.clone();
        again(self, key, why.lines().next().unwrap_or_default(), window, cx);
    }

    /// What a quit says of the work and the SFTP transfers it ends, after what it says already.
    pub(in crate::workspace) fn with_pending(
        &self,
        says: Option<String>,
        cx: &App,
    ) -> Option<String> {
        let transfers = match sftp_running(cx) {
            0 => None,
            1 => Some("A transfer is running and will be cancelled.".to_owned()),
            n => Some(format!("{n} transfers are running and will be cancelled.")),
        };
        let mut lines: Vec<&str> = says.as_deref().into_iter().collect();
        lines.extend(transfers.as_deref());
        for pending in self.projects.pending.iter().filter(|pending| pending.runs()) {
            if !lines.contains(&pending.begun.words.quit) {
                lines.push(pending.begun.words.quit);
            }
        }
        lines.extend(self.quit_says_setup());
        (!lines.is_empty()).then(|| lines.join(" "))
    }

    /// The app ends: what is being made or transferred ends too, and clears away what it made so
    /// far.
    pub(in crate::workspace) fn quit_pending(&mut self, cx: &App) {
        let pending = &self.projects.pending;
        pending.iter().for_each(|pending| pending.watch.cancel());
        self.end_setups();
        let engine = cx.try_global::<SftpEngine>().map(|engine| &engine.0);
        if let Some(engine) = engine {
            engine.cancel_all();
        }
        let copies = || engine.is_some_and(Engine::is_running);
        let until = Instant::now() + QUIT_WAIT;
        let over = |p: &Pending| p.thread.as_ref().is_none_or(JoinHandle::is_finished);
        let works = || copies() || !pending.iter().all(over) || !self.setups_are_over();
        while works() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
    }
}
