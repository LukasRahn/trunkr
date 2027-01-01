//! An agent that runs on without the app: what the app did to an engine is written down ([`Recorder`])
//! beside what the agent said, and an engine of the next app that is told all of it in the same order
//! stands where the last one stood ([`replay`]). An engine does no IO and looks at no clock, so it
//! comes out the same. What it writes on the way was written before: only what goes past that is new.
//!
//! The app that reads it may be a newer one. Where its engine would have asked the agent for other
//! things than were asked, the answers would be taken for other ones: then nothing is replayed, and
//! the conversation goes on with a new program.

use std::collections::VecDeque;
use std::path::Path;

use serde_json::{Value, json};
use std::sync::Arc;

use crate::acp::Acp;
use crate::claude::Claude;
use crate::codex::Codex;
use crate::command::Protocol;
use crate::engine::{Did, Done, Edit, Engine, Image, Message};
use crate::history::{Mark, Past};
use crate::model::{Answer, Chat};
use crate::page;

/// What is written down here; another one is read by no app that does not know it.
const VERSION: u64 = 1;
/// A longer line of ours carries pictures: that it was one is all that is compared.
const LONG: usize = 64 * 1024;
/// The shape of a request for what a command wrote.
const OUTPUT: &str = "get_task_output ";

/// How an engine began: enough to begin another one the same way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Begin {
    pub protocol: Protocol,
    pub mode: Option<String>,
    pub model: Option<String>,
    /// The conversation it goes on with.
    pub resume: Option<String>,
    pub folder: String,
    /// The agent hears that it can write pages.
    pub pages: bool,
    /// What was said before it began, in the agent's own file.
    past: Option<Mark>,
}

impl Begin {
    pub fn new(
        protocol: Protocol,
        mode: Option<&str>,
        model: Option<&str>,
        resume: Option<&str>,
        folder: &str,
        pages: bool,
    ) -> Begin {
        let own = |text: Option<&str>| text.map(str::to_owned);
        let (mode, model, resume) = (own(mode), own(model), own(resume));
        Begin { protocol, mode, model, resume, folder: folder.to_owned(), pages, past: None }
    }

    /// The engine, and why it does not show what was said before, which is in `file`: the agent
    /// itself does not say it again.
    pub fn first(&mut self, file: Option<&Path>) -> (Box<dyn Engine>, std::io::Result<()>) {
        match file.map(Past::read_marked).transpose() {
            Ok(past) => {
                let (past, mark) = past.unzip();
                self.past = mark;
                (self.engine(&past.unwrap_or_default()), Ok(()))
            }
            Err(e) => (self.engine(&Past::default()), Err(e)),
        }
    }

    /// The same engine once more. What was said before and is gone now does not show.
    fn again(&self) -> Box<dyn Engine> {
        let past = self.past.as_ref().and_then(|mark| Past::read_to(mark).ok());
        self.engine(&past.unwrap_or_default())
    }

    fn engine(&self, past: &Past) -> Box<dyn Engine> {
        let (resume, mode) = (self.resume.as_deref(), self.mode.as_deref());
        match self.protocol {
            Protocol::Claude => {
                let note = self.pages.then_some(page::NOTE);
                let mut claude = Claude::told(mode, resume.is_some(), note);
                if !past.is_empty() {
                    claude.remember(past);
                }
                Box::new(claude)
            }
            Protocol::Codex => {
                let codex = Codex::new(&self.folder, resume, self.model.as_deref(), mode);
                Box::new(if self.pages { codex } else { codex.without_pages() })
            }
            Protocol::Acp => {
                let acp = Acp::new(&self.folder, resume);
                Box::new(if self.pages { acp } else { acp.without_pages() })
            }
        }
    }

    /// As the next app reads it ([`Begin::read`]). `agent`: whose chat it is.
    pub fn text(&self, agent: &str) -> String {
        let protocol = match self.protocol {
            Protocol::Claude => "claude",
            Protocol::Codex => "codex",
            Protocol::Acp => "acp",
        };
        json!({"v": VERSION, "agent": agent, "protocol": protocol, "mode": self.mode,
            "model": self.model, "resume": self.resume, "folder": self.folder,
            "pages": self.pages, "past": self.past.as_ref().map(Mark::json)})
        .to_string()
    }

    /// Whose chat it is, and how it began.
    pub fn read(text: &str) -> Option<(String, Begin)> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v.get("v")?.as_u64()? != VERSION {
            return None;
        }
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        let protocol = match text("protocol")?.as_str() {
            "claude" => Protocol::Claude,
            "codex" => Protocol::Codex,
            "acp" => Protocol::Acp,
            _ => return None,
        };
        let begin = Begin {
            protocol,
            mode: text("mode"),
            model: text("model"),
            resume: text("resume"),
            folder: text("folder")?,
            pages: v.get("pages")?.as_bool()?,
            past: match v.get("past")? {
                Value::Null => None,
                past => Some(Mark::of_json(past)?),
            },
        };
        Some((text("agent")?, begin))
    }
}

/// One thing that happened, as the holder kept it.
pub enum Was<'a> {
    /// The agent's line, the `n`th, at `at`.
    Line {
        n: u64,
        at: u64,
        text: &'a str,
    },
    /// What [`Done::note`] said.
    Did(&'a str),
    Ended {
        at: u64,
        why: &'a str,
    },
}

/// One thing the app did: behind which line of the agent's, when, and what.
struct Step {
    after: u64,
    at: u64,
    did: Did,
}

/// Lets an engine work and writes down what is done to it.
pub struct Recorder {
    engine: Box<dyn Engine>,
    now: u64,
    /// The number of the last line it heard.
    heard: u64,
    steps: Vec<Step>,
    out: Vec<String>,
    /// What is asked for the moment alone, a command's output each second: that is no part of the
    /// notes, and another engine asks for what it lacks.
    brief: Vec<String>,
    /// The names of such requests that wait for their answer.
    asked: Vec<String>,
    /// The lines with their answers, which need not be kept.
    forget: Vec<u64>,
}

impl Recorder {
    pub fn new(engine: Box<dyn Engine>) -> Recorder {
        Recorder {
            engine,
            now: 0,
            heard: 0,
            steps: Vec::new(),
            out: Vec::new(),
            brief: Vec::new(),
            asked: Vec::new(),
            forget: Vec::new(),
        }
    }

    fn does(&mut self, did: Did) {
        apply(&mut *self.engine, did.clone());
        self.steps.push(Step { after: self.heard, at: self.now, did });
    }

    /// What the engine has to write, in its order.
    fn collect(&mut self) {
        for line in self.engine.take_out() {
            if shape(&line).starts_with(OUTPUT) {
                self.asked.extend(name_of(&line));
                self.brief.push(line);
            } else {
                self.out.push(line);
            }
        }
    }
}

fn apply(engine: &mut dyn Engine, did: Did) {
    match did {
        Did::Send { message, id } => engine.send_as(message, id),
        Did::Interrupt => engine.interrupt(),
        Did::Answer(number, answer) => engine.answer(number, answer),
        Did::Model(id) => engine.set_model(&id),
        Did::Effort(effort) => engine.set_effort(&effort),
        Did::Mode(id) => engine.set_mode(&id),
        Did::StopTask(id) => engine.stop_task(&id),
        Did::Refresh => engine.refresh(),
        Did::Edit(edit, at) => engine.edit(edit, at),
    }
}

impl Engine for Recorder {
    fn chat(&self) -> &Chat {
        self.engine.chat()
    }
    fn chat_mut(&mut self) -> &mut Chat {
        self.engine.chat_mut()
    }
    fn set_now(&mut self, now: u64) {
        self.now = now;
        self.engine.set_now(now);
    }
    fn hears(&mut self, n: u64) {
        self.heard = n;
    }
    fn receive(&mut self, line: &str) {
        if !self.asked.is_empty()
            && let Some(name) = name_of(line)
            && let Some(at) = self.asked.iter().position(|asked| *asked == name)
        {
            self.asked.swap_remove(at);
            self.forget.push(self.heard);
        }
        self.engine.receive(line);
    }
    fn take_out(&mut self) -> Vec<String> {
        self.collect();
        self.out.append(&mut self.brief);
        std::mem::take(&mut self.out)
    }
    fn take_done(&mut self) -> Option<Done> {
        self.collect();
        let wrote: Vec<String> = self.out.iter().map(|line| shape(line)).collect();
        let steps: Vec<Value> =
            self.steps.drain(..).map(|s| json!([s.after, s.at, s.did.json()])).collect();
        let tells = !wrote.is_empty() || !steps.is_empty();
        let note = tells.then(|| json!({"did": steps, "wrote": wrote}).to_string());
        let (lines, forget) = (self.take_out(), std::mem::take(&mut self.forget));
        let none = lines.is_empty() && note.is_none() && forget.is_empty();
        (!none).then(|| Done { note: note.unwrap_or_default(), lines, forget })
    }
    fn send(&mut self, message: Message) {
        self.send_as(message, crate::engine::new_id());
    }
    fn send_as(&mut self, message: Message, id: String) {
        self.does(Did::Send { message, id });
    }
    fn steers(&self) -> bool {
        self.engine.steers()
    }
    fn takes_images(&self) -> bool {
        self.engine.takes_images()
    }
    fn interrupt(&mut self) {
        self.does(Did::Interrupt);
    }
    fn answer(&mut self, number: u64, answer: Answer) {
        self.does(Did::Answer(number, answer));
    }
    fn asked_before(&self) -> Option<u64> {
        self.engine.asked_before()
    }
    fn set_model(&mut self, id: &str) {
        self.does(Did::Model(id.to_owned()));
    }
    fn set_effort(&mut self, effort: &str) {
        self.does(Did::Effort(effort.to_owned()));
    }
    fn set_mode(&mut self, id: &str) {
        self.does(Did::Mode(id.to_owned()));
    }
    fn stop_task(&mut self, id: &str) {
        self.does(Did::StopTask(id.to_owned()));
    }
    fn read_task(&mut self, id: &str) {
        self.engine.read_task(id);
    }
    fn read_step(&mut self, flow: &str, id: &str, past: &Past) {
        // From a file that is read again when the page opens again.
        self.engine.read_step(flow, id, past);
    }
    fn refresh(&mut self) {
        self.does(Did::Refresh);
    }
    fn edit(&mut self, edit: Edit, at: Option<u64>) {
        self.does(Did::Edit(edit, at));
    }
    fn agreed(&mut self) -> bool {
        self.engine.agreed()
    }
    fn exited(&mut self, why: &str) {
        // The holder tells that itself.
        self.engine.exited(why);
    }
}

/// The engine that began as `begin` says, told all that `was`, in order. What it then writes that was
/// not written yet waits in it. `None`: it cannot be gone on with.
pub fn replay<'a>(begin: &Begin, was: impl IntoIterator<Item = Was<'a>>) -> Option<Recorder> {
    let (mut steps, mut lines, mut end) = (VecDeque::new(), Vec::new(), None);
    let mut wrote = Vec::new();
    for was in was {
        match was {
            Was::Line { n, at, text } => lines.push((n, at, text)),
            Was::Ended { at, why } => end = Some((at, why)),
            Was::Did(note) => {
                let note: Value = serde_json::from_str(note).ok()?;
                for step in note.get("did")?.as_array()? {
                    let [after, at, did] = step.as_array()?.as_slice() else { return None };
                    let did = Did::of_json(did)?;
                    steps.push_back(Step { after: after.as_u64()?, at: at.as_u64()?, did });
                }
                let shapes = note.get("wrote")?.as_array()?;
                wrote.extend(shapes.iter().map(|s| s.as_str().map(str::to_owned)));
            }
        }
    }
    let mut engine = Recorder::new(begin.again());
    let does = |engine: &mut Recorder, step: Step| {
        engine.set_now(step.at);
        apply(&mut *engine.engine, step.did);
    };
    for &(n, at, text) in &lines {
        while let Some(step) = steps.pop_front_if(|step| step.after < n) {
            does(&mut engine, step);
        }
        engine.set_now(at);
        engine.hears(n);
        engine.receive(text);
    }
    steps.into_iter().for_each(|step| does(&mut engine, step));
    engine.collect();
    let again = engine.out.iter().map(|line| Some(shape(line)));
    if wrote.len() > engine.out.len() || !wrote.iter().cloned().eq(again.take(wrote.len())) {
        return None;
    }
    engine.out.drain(..wrote.len());
    if let Some((at, why)) = end {
        engine.set_now(at);
        engine.exited(why);
    }
    Some(engine)
}

/// What a request or its answer goes by.
fn name_of(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    let id = ["/request_id", "/response/request_id", "/id", "/uuid"];
    match id.into_iter().find_map(|at| v.pointer(at))? {
        Value::String(id) => Some(id.clone()),
        id => Some(id.to_string()),
    }
}

/// What a line of ours asks for, and under which name: the words themselves may be others in another
/// version.
fn shape(line: &str) -> String {
    if line.len() > LONG {
        return "long".into();
    }
    let v: Value = serde_json::from_str(line).unwrap_or_default();
    let what = ["/request/subtype", "/method", "/type"];
    let what = what.into_iter().find_map(|at| v.pointer(at)?.as_str()).unwrap_or_default();
    format!("{what} {}", name_of(line).unwrap_or_default())
}

impl Did {
    fn json(&self) -> Value {
        match self {
            Did::Send { message, id } => {
                let images: Vec<Value> = message
                    .images
                    .iter()
                    .map(|i| json!({"mime": i.mime, "data": &*i.base64, "path": i.path}))
                    .collect();
                json!({"send": message.whole(), "images": images, "id": id})
            }
            Did::Interrupt => json!({"interrupt": true}),
            Did::Answer(number, Answer::Choice { id, words }) => {
                json!({"answer": number, "choice": id, "words": words})
            }
            Did::Answer(number, Answer::Questions(given)) => {
                json!({"answer": number, "given": given})
            }
            Did::Answer(number, Answer::Dismiss) => json!({"answer": number}),
            Did::Model(id) => json!({"model": id}),
            Did::Effort(effort) => json!({"effort": effort}),
            Did::Mode(id) => json!({"mode": id}),
            Did::StopTask(id) => json!({"stop": id}),
            Did::Refresh => json!({"refresh": true}),
            Did::Edit(Edit::Answered(number), _) => json!({"answered": number}),
            Did::Edit(Edit::Waited(ms), _) => json!({"waited": ms}),
            Did::Edit(Edit::Warns(text), at) => json!({"warns": text, "at": at}),
            Did::Edit(Edit::PastLimit, _) => json!({"past_limit": true}),
            Did::Edit(Edit::SignedIn, _) => json!({"signed_in": true}),
        }
    }

    fn of_json(v: &Value) -> Option<Did> {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let (key, first) = v.as_object()?.iter().next()?;
        Some(match key.as_str() {
            "send" => {
                let image = |i: &Value| {
                    let base64: Arc<str> = i.get("data")?.as_str()?.into();
                    let path = i.get("path").and_then(Value::as_str).map(str::to_owned);
                    Some(Image { mime: text(i.get("mime")?)?, base64, path })
                };
                let images = v.get("images")?.as_array()?.iter().map(image);
                let images = images.collect::<Option<_>>()?;
                let message = Message { text: text(first)?, images, pasted: Vec::new() };
                Did::Send { message, id: text(v.get("id")?)? }
            }
            "interrupt" => Did::Interrupt,
            "answer" => {
                let all = |one: &Value| one.as_array()?.iter().map(text).collect::<Option<_>>();
                let given = |list: &Value| list.as_array()?.iter().map(all).collect::<Option<_>>();
                let answer = match (v.get("choice"), v.get("given")) {
                    (Some(id), _) => {
                        Answer::Choice { id: text(id)?, words: text(v.get("words")?)? }
                    }
                    (None, Some(list)) => Answer::Questions(given(list)?),
                    (None, None) => Answer::Dismiss,
                };
                Did::Answer(first.as_u64()?, answer)
            }
            "model" => Did::Model(text(first)?),
            "effort" => Did::Effort(text(first)?),
            "mode" => Did::Mode(text(first)?),
            "stop" => Did::StopTask(text(first)?),
            "refresh" => Did::Refresh,
            "answered" => Did::Edit(Edit::Answered(first.as_u64()?), None),
            "waited" => Did::Edit(Edit::Waited(first.as_u64()?), None),
            "warns" => Did::Edit(Edit::Warns(text(first)?), v.get("at").and_then(Value::as_u64)),
            "past_limit" => Did::Edit(Edit::PastLimit, None),
            "signed_in" => Did::Edit(Edit::SignedIn, None),
            _ => return None,
        })
    }
}
