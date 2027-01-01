//! A chat's agent in a holder: on pipes, with no terminal. The holder keeps what was said and done,
//! and the next app reads from that where the conversation stands ([`trunkr_chat::record`]). Where it
//! cannot, the agent ends, and the conversation goes on with a new one.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{io, thread};

use trunkr_chat::engine::{Done, Engine as _};
use trunkr_chat::model::Phase;
use trunkr_chat::record::{Begin, Recorder, Was, replay};
use trunkr_holder::client::{self, Act};
use trunkr_holder::journal::Entry as Said;
use trunkr_holder::{Spec, wire};
use trunkr_process::Gone;
use trunkr_term::SpawnSpec;

use super::{Entry, Holders, Kept, KeptTools, alive};

/// How long what was sent last may take to go out as the app ends.
const WRITTEN: Duration = Duration::from_secs(1);
/// How long an agent that is told to end may take: one that does not listen is ended after 3 s.
const ENDS: Duration = Duration::from_secs(6);

/// An agent in its holder, as long as this app has to do with it. Dropped, it ends, unless the app
/// has [let it go](HeldChat::let_go).
pub(crate) struct HeldChat {
    act: Option<Act>,
    /// What it said before this app was there, where nobody has read it.
    pub(crate) first: Vec<Said>,
    /// What it says from now on. Closed without its end: the holder went.
    pub(crate) says: async_channel::Receiver<Said>,
    full: Arc<AtomicBool>,
    holders: Arc<Holders>,
    entry: Entry,
    pid: u32,
}

impl HeldChat {
    /// The agent's process.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// When the agent itself has ended, whoever ends it.
    pub(crate) fn gone(&self) -> Gone {
        gone(self.entry.process)
    }

    pub(crate) fn does(&self, done: Done) {
        let Done { note, lines, forget } = done;
        if let Some(act) = &self.act {
            act.does(&wire::Done { note, lines, forget });
        }
    }

    /// Whether the next app can go on with it.
    pub(crate) fn goes_on(&self) -> bool {
        !self.full.load(Ordering::SeqCst)
    }

    /// It runs on without this app, which waits until it has all that was sent.
    pub(crate) fn let_go(mut self) {
        if let Some(act) = self.act.take() {
            act.finish(WRITTEN);
        }
    }
}

impl Drop for HeldChat {
    fn drop(&mut self) {
        // One that came up only as the app quits ends too: nobody let it go. A start that fails before
        // its window is there closes no pane.
        let closes = self.holders.up.load(Ordering::SeqCst) && !thread::panicking();
        if self.act.take().is_some() && closes {
            // By its own entry: the file may be locked, or name another holder for the pane by now.
            if self.entry.runs() {
                self.entry.end();
            }
            self.holders.forget(&self.entry.address);
        }
    }
}

fn gone(process: Option<(u32, u64)>) -> Gone {
    Gone::when(move || !process.is_some_and(|(pid, start)| alive(pid, start)))
}

/// What the start of the app finds of a pane whose program had a holder.
pub(crate) enum Found {
    Terminal(Box<Kept>),
    /// A chat whose agent ran on.
    Chat(Box<KeptChat>),
    /// A chat whose agent ran on, but there is nothing to go on with. It has ended.
    Ended,
    /// As before, and it does not end.
    Stuck,
}

/// A chat whose agent ran on without the app.
pub(crate) struct KeptChat {
    /// Which agent it is, by id.
    pub agent: String,
    pub engine: Recorder,
    /// The conversation it began with.
    pub talk: Option<String>,
    /// When it said something last.
    pub at: u64,
    pub program: HeldChat,
    pub cwd: PathBuf,
    pub tools: Option<KeptTools>,
}

/// What a chat's agent starts as.
pub(crate) struct ChatSpec<'a> {
    pub leaf: &'a str,
    pub account: Option<&'a str>,
    /// How its conversation begins, for the next app ([`Begin::text`]).
    pub begins: String,
    pub launch: &'a trunkr_process::Launch,
    pub cwd: &'a Path,
    pub env: &'a [(String, Option<String>)],
}

impl Holders {
    /// Starts a chat's agent in a holder of its own. An error: nothing runs.
    pub(crate) fn spawn_chat(self: &Arc<Self>, chat: ChatSpec<'_>) -> io::Result<HeldChat> {
        let ChatSpec { leaf, account, begins, launch, cwd, env } = chat;
        let trunkr_process::Launch { program, args } = launch.clone();
        let spec = SpawnSpec { program, args, cwd: cwd.to_owned(), env: env.to_vec() };
        let about = (leaf, account.map(Ok), &spec);
        let fits = |spec: Spec| Some(Spec { chat: Some(begins), ..spec });
        self.start(about, true, fits, |entry, token| {
            let chat = client::attach_chat(&entry.address, entry.holder, token)?;
            Ok(self.held(entry, chat))
        })
    }

    fn held(self: &Arc<Self>, entry: &Entry, chat: client::Chat) -> HeldChat {
        HeldChat {
            act: Some(chat.act),
            first: chat.before,
            says: chat.says,
            full: chat.full,
            holders: self.clone(),
            entry: entry.clone(),
            pid: chat.pid,
        }
    }

    /// What ran on of `leaves` without the app, by leaf. All are asked at once: a holder that is
    /// silent takes 5 s.
    pub(crate) fn find(self: &Arc<Self>, leaves: &[String]) -> HashMap<String, Found> {
        thread::scope(|scope| {
            let find = |leaf: &String| {
                let terminal = self.attach(leaf).map(|kept| Found::Terminal(Box::new(kept)));
                terminal.or_else(|| self.find_chat(leaf))
            };
            let all: Vec<_> =
                leaves.iter().map(|leaf| (leaf, scope.spawn(move || find(leaf)))).collect();
            let found = all.into_iter().map(|(leaf, one)| Some((leaf.clone(), one.join().ok()??)));
            found.flatten().collect()
        })
    }

    /// Leaf `leaf`'s chat, where its agent ran on without the app. `None`: it did not. It waits for
    /// the end of an agent there is nothing to go on with: two in one conversation would tear it
    /// apart.
    fn find_chat(self: &Arc<Self>, leaf: &str) -> Option<Found> {
        let entry = self.read().ok()?.remove(leaf).filter(|entry| entry.chat)?;
        if !entry.runs() {
            self.forget(&entry.address);
            return None;
        }
        match self.join(&entry) {
            Ok(kept) => Some(Found::Chat(Box::new(kept))),
            Err(why) => {
                log::error!("the agent of {leaf} ran on, and a new one takes its place: {why}");
                let _ = self.end_one(leaf, &entry.address);
                let ended = gone(entry.process).wait(ENDS);
                Some(if ended { Found::Ended } else { Found::Stuck })
            }
        }
    }

    fn join(self: &Arc<Self>, entry: &Entry) -> io::Result<KeptChat> {
        let unread = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
        let token = self.token_of(entry)?;
        let chat = client::attach_chat(&entry.address, entry.holder, &token)?;
        if !chat.began.whole {
            return Err(unread("it said more than is kept"));
        }
        let (agent, begin) =
            Begin::read(&chat.began.chat).ok_or_else(|| unread("how it began does not read"))?;
        let was = chat.before.iter().map(|said| match said {
            Said::Line { n, at, text } => Was::Line { n: *n, at: *at, text },
            Said::Did(note) => Was::Did(note),
            Said::Ended { at, why } => Was::Ended { at: *at, why },
        });
        let at = chat.before.iter().rev().find_map(|said| match said {
            Said::Line { at, .. } | Said::Ended { at, .. } => Some(*at),
            Said::Did(_) => None,
        });
        // However wrong it is: the app starts.
        let engine = catch_unwind(AssertUnwindSafe(|| replay(&begin, was))).ok().flatten();
        let engine = engine.ok_or_else(|| unread("what it did does not read"))?;
        if let Phase::Ended(why) = &engine.chat().phase {
            return Err(unread(&format!("it ended by itself: {why}")));
        }
        let mut program = self.held(entry, chat);
        program.first.clear();
        Ok(KeptChat {
            agent,
            engine,
            talk: begin.resume,
            at: at.unwrap_or(entry.started),
            program,
            cwd: entry.cwd.clone(),
            tools: self.tools_of(entry),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use trunkr_chat::command::Protocol;
    use trunkr_chat::engine::{Engine, Message};
    use trunkr_chat::model::{Chat, Kind};
    use trunkr_secrets::SafeStorage;

    use super::*;
    use crate::holders::tests::{built_holder, soon};

    /// A made-up Claude Code without a model: it says three words of an answer, one each
    /// [`BEAT`], and answers `quit` by going.
    const AGENT: &str = "
        const lines = require('readline').createInterface({ input: process.stdin });
        const sid = '7c1e5a3b-2d4f-4a6e-9b8c-000000000001';
        const say = (m) => process.stdout.write(JSON.stringify({ session_id: sid, ...m }) + '\\n');
        const nap = (ms) => new Promise((go) => setTimeout(go, ms));
        let n = 0;
        lines.on('close', () => {});
        lines.on('line', async (line) => {
          const m = JSON.parse(line);
          if (m.type === 'control_request')
            return say({ type: 'control_response', response: { subtype: 'success',
              request_id: m.request_id, response: { commands: [], models: [] } } });
          if (m.type !== 'user') return;
          say({ ...m, isReplay: true });
          const text = [].concat(m.message.content).map((c) => c.text ?? c).join('');
          if (text === 'quit') process.exit(0);
          say({ type: 'system', subtype: 'init', cwd: process.cwd(), model: 'claude-opus-5-6',
            permissionMode: 'default', tools: [], slash_commands: [] });
          for (const word of ['one', 'two', `three of ${text.length}`]) {
            await nap(BEAT);
            say({ type: 'assistant', parent_tool_use_id: null, message: { id: `m${++n}`,
              type: 'message', role: 'assistant', model: 'claude-opus-5-6', stop_reason: null,
              content: [{ type: 'text', text: word }] } });
          }
          say({ type: 'result', subtype: 'success', is_error: false, result: '' });
        });
        setInterval(() => {}, 1000);";

    fn node() -> PathBuf {
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = std::env::split_paths(&path).map(|dir| dir.join(name)).find(|p| p.is_file());
        found.expect("node is on the PATH")
    }

    /// The holders of the data folder `dir`, of an app that is up.
    pub(crate) fn holders_in(dir: &Path) -> Arc<Holders> {
        let holders = Holders::with(dir, built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        holders
    }

    /// [`AGENT`] for leaf `leaf`, which takes `beat` ms for each word; `begins` for what the app says
    /// of its beginning.
    pub(crate) fn agent(
        holders: &Arc<Holders>,
        leaf: &str,
        beat: u32,
        begins: Option<&str>,
    ) -> (HeldChat, Box<dyn Engine>) {
        let cwd = holders.dir.clone();
        let folder = cwd.to_string_lossy().into_owned();
        let (protocol, mode, model) = (Protocol::Claude, None, None);
        let mut begin =
            Begin { protocol, mode, model, resume: None, folder, pages: false, past: None };
        let (engine, _) = begin.first(None);
        let script = AGENT.replace("BEAT", &beat.to_string());
        let launch = trunkr_process::Launch { program: node(), args: vec!["-e".into(), script] };
        let begins = begins.map_or_else(|| begin.text("claude"), Into::into);
        let (launch, cwd) = (&launch, &*cwd);
        let chat = ChatSpec { leaf, account: None, begins, launch, cwd, env: &[] };
        (holders.spawn_chat(chat).unwrap(), Box::new(Recorder::new(engine)))
    }

    /// The agent hears what there is to write, and `engine` what it says, until `done`.
    fn talks(held: &HeldChat, engine: &mut dyn Engine, done: impl Fn(&Chat) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        let mut first = held.first.clone().into_iter();
        while !done(engine.chat()) {
            assert!(Instant::now() < until, "{:?}", said(engine.chat()));
            if let Some(what) = engine.take_done() {
                held.does(what);
            }
            match first.next().or_else(|| held.says.try_recv().ok()) {
                Some(Said::Line { n, at, text }) => {
                    engine.hears(n);
                    engine.set_now(at);
                    engine.receive(&text);
                }
                Some(Said::Ended { why, .. }) => engine.exited(&why),
                Some(Said::Did(_)) => {}
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
        if let Some(what) = engine.take_done() {
            held.does(what);
        }
    }

    /// What the agent said.
    fn said(chat: &Chat) -> Vec<String> {
        let texts = chat.thread.entries().iter().filter_map(|entry| match &entry.kind {
            Kind::Text { text, .. } => Some(text.clone()),
            _ => None,
        });
        texts.collect()
    }

    fn runs(held: &HeldChat) -> bool {
        !held.gone().wait(Duration::ZERO)
    }

    /// WHEN the app is closed while an agent works THEN that works on, and the next start shows all
    /// it said, and talks to it; once its pane closes, it ends and nobody names it any more.
    #[test]
    fn a_chats_agent_works_on_while_the_app_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (held, mut engine) = agent(&holders, "pane-1", 300, None);
        let pid = held.pid();
        talks(&held, &mut *engine, |chat| chat.phase == Phase::Ready);
        engine.send(Message::says("hello"));
        talks(&held, &mut *engine, |chat| said(chat).len() == 1);
        // Its terminal is none, and no tab lost it.
        assert!(holders.attach("pane-1").is_none());
        held.let_go();
        thread::sleep(Duration::from_millis(900));

        let found = holders.find(&["pane-1".into(), "pane-2".into()]);
        let Some(Found::Chat(kept)) = found.into_values().next() else { panic!("it ended") };
        let KeptChat { agent, engine, program, .. } = *kept;
        assert_eq!((agent.as_str(), program.pid()), ("claude", pid));
        let mut engine: Box<dyn Engine> = Box::new(engine);
        assert_eq!(said(engine.chat()), ["one", "two", "three of 5"], "said without the app");
        assert_eq!(engine.chat().phase, Phase::Ready);
        engine.send(Message::says("go on"));
        talks(&program, &mut *engine, |chat| said(chat).len() == 6 && chat.phase == Phase::Ready);
        assert_eq!(said(engine.chat()).last().unwrap(), "three of 5");
        let gone = program.gone();
        drop(program);
        assert!(gone.wait(Duration::from_secs(10)), "its pane closed");
        assert!(holders.read().unwrap().is_empty());
    }

    /// WHEN the app goes right after the user sent something long THEN the agent has all of it.
    #[test]
    fn what_was_sent_last_goes_out() {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (held, mut engine) = agent(&holders, "pane-1", 1, None);
        talks(&held, &mut *engine, |chat| chat.phase == Phase::Ready);
        engine.send(Message::says("x".repeat(3_000_000)));
        held.does(engine.take_done().unwrap());
        held.let_go();
        let Some(Found::Chat(kept)) = holders.find(&["pane-1".into()]).remove("pane-1") else {
            panic!("it ended")
        };
        let mut engine: Box<dyn Engine> = Box::new(kept.engine);
        let over = |chat: &Chat| said(chat).len() == 3 && chat.phase == Phase::Ready;
        talks(&kept.program, &mut *engine, over);
        assert_eq!(said(engine.chat()).last().unwrap(), "three of 3000000");
    }

    /// WHEN nothing can be gone on with THEN the agent has ended before another one takes its
    /// conversation: how it began does not read, or it ended by itself meanwhile.
    #[test]
    fn one_nobody_can_go_on_with_ends_first() {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (newer, _) = agent(&holders, "pane-1", 1, Some(r#"{"v":99}"#));
        let (quits, mut engine) = agent(&holders, "pane-2", 1, None);
        talks(&quits, &mut *engine, |chat| chat.phase == Phase::Ready);
        engine.send(Message::says("quit"));
        quits.does(engine.take_done().unwrap());
        let gone = [newer.gone(), quits.gone()];
        newer.let_go();
        quits.let_go();
        assert!(gone[1].wait(Duration::from_secs(10)));

        let found = holders.find(&["pane-1".into(), "pane-2".into()]);
        assert!(matches!(found["pane-1"], Found::Ended));
        assert!(gone[0].wait(Duration::ZERO), "it has ended by then");
        // Its holder may have gone as well by now, or hear only now that it ended, and says so next.
        let over = |found: &Found| match found {
            Found::Ended => true,
            Found::Chat(kept) => {
                soon(|| matches!(kept.program.says.try_recv(), Ok(Said::Ended { .. })))
            }
            _ => false,
        };
        assert!(found.get("pane-2").is_none_or(over));
        drop(found);
        assert!(soon(|| holders.read().unwrap().is_empty()));
    }

    /// WHEN the file that names the agents cannot be read THEN a chat that closes still ends its own;
    /// WHEN a start fails before its window is there THEN the agents it found work on.
    #[test]
    fn a_chat_that_closes_ends_its_own_agent_and_a_start_that_fails_ends_none() {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (one, mut engine) = agent(&holders, "pane-1", 1, None);
        talks(&one, &mut *engine, |chat| chat.phase == Phase::Ready);
        one.let_go();
        // As the next app, whose window does not open.
        holders.up.store(false, Ordering::SeqCst);
        let found = holders.find(&["pane-1".into()]).remove("pane-1");
        let Some(Found::Chat(kept)) = found else { panic!("it ended") };
        let gone = kept.program.gone();
        drop(kept);
        assert!(!gone.wait(Duration::from_secs(1)), "it works on");

        holders.end_with_panes();
        let found = holders.find(&["pane-1".into()]).remove("pane-1");
        let Some(Found::Chat(kept)) = found else { panic!("it ended") };
        std::fs::write(dir.path().join(super::super::REGISTRY), "{").unwrap();
        drop(kept);
        assert!(gone.wait(Duration::from_secs(10)), "its chat closed");
    }

    /// WHEN no tab shows a chat any more THEN its agent ends with the start, and none comes back as
    /// a terminal; "End all" ends them too.
    #[test]
    fn a_chat_without_a_tab_ends() {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (one, _) = agent(&holders, "pane-1", 1, None);
        let (two, _) = agent(&holders, "pane-2", 1, None);
        assert_eq!(holders.running_except(&["pane-1".into()]).agents, 1);
        assert!(holders.lost(&["pane-2".into()]).is_empty());
        assert!(soon(|| !runs(&one)));
        assert!(runs(&two));
        holders.end_all();
        assert!(soon(|| !runs(&two)));
    }
}
