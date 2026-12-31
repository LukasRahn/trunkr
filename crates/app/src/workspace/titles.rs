//! What a pane's conversation is about, in its agent's own words: the title each agent keeps of it.
//! Claude Code writes it into the transcript, Codex into its own records
//! (`trunkr_pulse::codex::title_of`); both are looked at while the conversation has none yet, so the
//! name is there early in a long first turn, and at once when Claude Code's terminal says a topic.
//! OpenCode's comes with its status. On a server nobody reads records: there it is the title Claude
//! Code gives its terminal, which tmux hands on. It names the pane
//! ([`Workspace::name_from_title`]) and the worktree its agent works in
//! ([`Workspace::follow_topics`]).
//!
//! A title is text from outside. shortcut: any program of the user's can write those records (or, on
//! a server, that title), so one
//! pane's agent could give another pane its title (never a pane the user named). Bind it to the pane
//! once agents are seen doing that.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, AsyncApp, Context, WeakEntity};
use trunkr_core::layout::PaneId;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::codex::title_of;
use trunkr_pulse::context::ContextReader;
use trunkr_pulse::{Agent, Key, PulseInfo, Status};

use super::{Workspace, context};

/// How long, in seconds, until each look at a conversation's records for its title; the last one
/// for as long as its agent works on without one.
const LOOKS: [u64; 6] = [2, 3, 5, 10, 20, 30];
/// How long after the terminal's title said a topic that is not in the records yet they are looked at
/// once more.
const AGAIN: Duration = Duration::from_secs(1);

/// Where a conversation's title is.
enum Records {
    Transcript(Arc<ContextReader>),
    Codex(PathBuf),
}

impl Records {
    /// The title of conversation `id`. Touches the disk.
    fn title(&self, id: &str) -> Option<String> {
        match self {
            // The read finds the transcript.
            Records::Transcript(reader) => reader.title(id).or_else(|| {
                reader.read(id);
                reader.title(id)
            }),
            Records::Codex(home) => title_of(home, id),
        }
    }
}

impl Workspace {
    /// Pane `pane` is in conversation `thread` from now on, or in none: that is what the snapshot
    /// records, and what a name can be about. `folder`: where it began, where its agent says so.
    pub(super) fn set_conversation(
        &mut self,
        pane: PaneId,
        thread: Option<Thread>,
        folder: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if p.agent.remembered == thread {
            return;
        }
        let folder = folder.map(PathBuf::from);
        let folder = folder.or_else(|| p.git.reported().map(PathBuf::from));
        let folder = folder.unwrap_or_else(|| p.cwd.clone());
        p.agent.on(thread, folder);
        let thread = p.agent.remembered.clone();
        if thread.is_some() {
            // It goes on here: no other pane is to begin with it too.
            for (_, p) in self.panes.iter_mut().filter(|(id, _)| **id != pane) {
                p.agent.waits.take_if(|waits| thread.as_ref() == Some(waits));
            }
        }
        if let Some(thread) = &thread {
            self.promise_is_for(pane, thread, cx);
        }
        self.name_is_about(pane, thread.as_ref().map(|thread| thread.id.as_str()));
        self.look_for_title(pane, cx);
        self.follow_topics(cx);
        cx.notify();
    }

    /// OpenCode's status `info` says what pane `pane`'s conversation is called.
    pub(super) fn title_from_status(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        cx: &mut Context<Self>,
    ) {
        let said = info.sid.as_deref().and_then(|sid| Thread::new(info.agent, sid));
        if let Some((thread, title)) = said.zip(info.title.clone()) {
            self.title_known(pane, &thread, title, cx);
        }
    }

    /// The conversation `thread` is called `title`: so is pane `pane` while it is on it.
    pub(super) fn title_known(
        &mut self,
        pane: PaneId,
        thread: &Thread,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if p.agent.remembered.as_ref() != Some(thread) || p.agent.title.as_ref() == Some(&title) {
            return;
        }
        self.is_called(pane, title, cx);
    }

    fn is_called(&mut self, pane: PaneId, title: String, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.agent.title = Some(title);
        self.name_from_title(pane);
        self.follow_topics(cx);
        cx.notify();
    }

    /// Pane `pane`, in a folder of a server, has the new status `info`. That does not say which
    /// conversation its Claude Code is in, so the tmux session it runs in stands for it: both go on
    /// while the connection or this app is gone. A start in it is another conversation; the end of a
    /// turn by an Esc, which reads the same (`status_after_key`), is not.
    pub(super) fn follow_there(&mut self, pane: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let there = p.launch.server_place().zip(p.launch.ssh_session.clone());
        // The connection ended, and nothing there.
        let Some((at, session)) = there.filter(|_| info.status != Status::Exited) else { return };
        let runs = info.agent == Agent::Claude && info.key != Some(Key::Idle);
        let last = p.pulse.last.as_ref().map(|last| last.status);
        let in_turn = matches!(last, Some(Status::Working | Status::Waiting));
        let starts = runs && !in_turn && info.key == Some(Key::Ready);
        if !runs || starts {
            let shells = p.view.read(cx).other_title().map(str::to_owned);
            p.agent.there = None;
            p.agent.over = p.agent.title.take().or(p.agent.over.take()).or(shells);
            self.name_is_about(pane, None);
        }
        let Some(p) = self.panes.get_mut(&pane).filter(|p| runs && p.agent.there.is_none()) else {
            // Its terminal may have said the topic before it was at work.
            return self.title_there(pane, cx);
        };
        p.agent.there = Some(session.clone());
        p.agent.began = Some((Instant::now(), at.text().into()));
        self.name_is_about(pane, Some(&session));
        self.follow_topics(cx);
        self.title_there(pane, cx);
        cx.notify();
    }

    /// The terminal's title of pane `pane` says something else, perhaps a topic. On a server that is
    /// all there is of it; here it only says when to look: the title is the records', as the terminal
    /// may still show the one of the conversation before.
    pub(super) fn topic_said(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.title_there(pane, cx);
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.launch.ssh.is_none()) else { return };
        let claude = p.agent.remembered.as_ref().is_some_and(|on| on.agent == Agent::Claude);
        let says = p.view.read(cx).may_say_topic();
        if !claude || !says || p.agent.title.is_some() {
            return;
        }
        let started = p.started;
        p.agent.topic_look = Some(cx.spawn(async move |this, cx| {
            Self::look_at_records(&this, pane, started, cx).await;
            cx.background_executor().timer(AGAIN).await;
            let nameless = this.read_with(cx, |ws, _| {
                ws.panes.get(&pane).is_some_and(|p| p.agent.title.is_none())
            });
            if nameless.unwrap_or(false) {
                Self::look_at_records(&this, pane, started, cx).await;
            }
        }));
    }

    /// The terminal's title of pane `pane` says another topic, or may be read from now on. The one of
    /// the conversation before, or the shell's, stands there until the next one has its own.
    pub(super) fn title_there(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let view = p.view.read(cx);
        let says = view.claude_topic().map(str::to_owned);
        if !view.may_say_topic() || says.is_some() && p.agent.over != says {
            p.agent.over = None;
        }
        let new =
            says.filter(|says| p.agent.there.is_some() && p.agent.over.as_ref() != Some(says));
        if let Some(title) = new.filter(|new| p.agent.title.as_ref() != Some(new)) {
            self.is_called(pane, title, cx);
        }
    }

    /// Looks for the title of pane `pane`'s conversation in its agent's records: once soon, and on
    /// while the agent works without one. One such look at a time.
    pub(super) fn look_for_title(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if p.agent.title_watched || p.agent.remembered.is_none() || p.launch.ssh.is_some() {
            return;
        }
        p.agent.title_watched = true;
        let started = p.started;
        cx.spawn(async move |this, cx| {
            for look in 0.. {
                let wait = LOOKS[usize::min(look, LOOKS.len() - 1)];
                cx.background_executor().timer(Duration::from_secs(wait)).await;
                let looked = Self::look_at_records(&this, pane, started, cx).await;
                let more = this.update(cx, |ws, cx| ws.looks_on(pane, started, looked, cx));
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// One look at the records of the conversation pane `pane` is in, whose title they may have by
    /// now: which conversation that was, or `None` where there are none to look at.
    async fn look_at_records(
        this: &WeakEntity<Self>,
        pane: PaneId,
        started: Instant,
        cx: &mut AsyncApp,
    ) -> Option<Thread> {
        let records = this.update(cx, |ws, cx| ws.records_of(pane, started, cx));
        let (thread, records) = records.ok()??;
        let id = thread.id.clone();
        let title = cx.background_spawn(async move { records.title(&id) }).await;
        if let Some(title) = title {
            this.update(cx, |ws, cx| ws.title_known(pane, &thread, title, cx)).ok()?;
        }
        Some(thread)
    }

    /// The conversation pane `pane` is in and where its title would be.
    fn records_of(
        &self,
        pane: PaneId,
        started: Instant,
        cx: &mut App,
    ) -> Option<(Thread, Records)> {
        let p = self.panes.get(&pane).filter(|p| p.started == started)?;
        let account = p.launch.account.as_deref().filter(|_| p.account_error.is_none());
        let thread = p.agent.remembered.clone()?;
        let records = match thread.agent {
            Agent::Claude => Records::Transcript(context::reader(cx)),
            Agent::Codex => Records::Codex(self.launcher.codex_home(account)?),
            Agent::OpenCode | Agent::Program => return None,
        };
        Some((thread, records))
    }

    /// Whether the look for a title goes on after the one at the records of `looked`: its agent works
    /// and has not named it, or pane `pane` is on another conversation by now.
    fn looks_on(
        &mut self,
        pane: PaneId,
        started: Instant,
        looked: Option<Thread>,
        cx: &App,
    ) -> bool {
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.started == started) else {
            return false;
        };
        let other = p.agent.remembered != looked;
        let works = p.view.read(cx).pulse().is_some_and(|info| info.status == Status::Working);
        p.agent.title_watched = looked.is_some() && (other || p.agent.title.is_none() && works);
        p.agent.title_watched
    }
}

#[cfg(test)]
impl Workspace {
    /// Pane `pane`'s Claude Code is in conversation `sid`, which it calls `title`.
    pub(super) fn converse(
        &mut self,
        pane: PaneId,
        sid: &str,
        title: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let thread = Thread::new(Agent::Claude, sid).unwrap();
        self.set_conversation(pane, Some(thread.clone()), None, cx);
        if let Some(title) = title {
            self.title_known(pane, &thread, title.to_owned(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;

    use super::super::failover::tests::{Cx, setup, write};
    use super::super::limits::tests::append;
    use super::super::pulse::tests::set_info;
    use super::*;

    /// A topic in the terminal's title has the records looked at there and then, and once more a
    /// second later. The name is theirs: what the terminal still says of the conversation before
    /// names nothing.
    #[gpui::test]
    fn a_topic_in_the_terminals_title_is_looked_up_at_once(cx: &mut TestAppContext) {
        let (view, cx, two) = setup(cx);
        let root = two.tmp.path().join("home").join(".claude");
        cx.update(|_, cx| context::read_from(root.clone(), cx));
        let begin = |sid: &str, cx: &mut Cx| {
            let file = root.join("projects").join("p").join(format!("{sid}.jsonl"));
            write(&file, "{\"type\":\"user\"}\n");
            let info = PulseInfo { sid: Some(sid.into()), ..PulseInfo::default() };
            set_info(&view, 2, PulseInfo { status: Status::Working, ..info }, cx);
            file
        };
        let titled = |title: Option<&str>, cx: &mut Cx| {
            let (pane, title) = (cx.update(|_, cx| view.read(cx).panes[&2].view.clone()), title);
            cx.update(|_, cx| pane.update(cx, |p, cx| p.titled(title.map(str::to_owned), cx)));
            cx.run_until_parked();
        };
        let named = |cx: &mut Cx| {
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).panes[&2].agent.title.clone())
        };
        let pass = |time: Duration, cx: &mut Cx| cx.executor().advance_clock(time);
        let row = |title: &str| json!({"type": "ai-title", "aiTitle": title});

        let first = begin("a", cx);
        append(&first, &[row("Fix the login")]);
        assert_eq!(named(cx), None, "nobody looked yet");
        titled(Some("\u{2733} Claude Code"), cx);
        assert_eq!(named(cx), None, "that is no topic");
        // Without its mark, where it reports its state itself.
        titled(Some("Fix the login"), cx);
        assert_eq!(named(cx).as_deref(), Some("Fix the login"));
        let label = cx.update(|_, cx| view.read(cx).pane_label(2, cx).to_string());
        assert_eq!(label, "Fix the login");

        let next = begin("b", cx);
        titled(None, cx);
        titled(Some("\u{2733} Fix the login"), cx);
        // Two of the looks that come by themselves are over then, and the next one is far off.
        pass(Duration::from_secs(LOOKS[0]), cx);
        assert_eq!(named(cx), None);
        pass(Duration::from_secs(LOOKS[1]), cx);
        assert_eq!(named(cx), None, "the conversation before is not this one");

        titled(Some("\u{2802} Write the tests"), cx);
        assert_eq!(named(cx), None);
        append(&next, &[row("Write the tests")]);
        pass(AGAIN, cx);
        assert_eq!(named(cx).as_deref(), Some("Write the tests"));
    }
}
