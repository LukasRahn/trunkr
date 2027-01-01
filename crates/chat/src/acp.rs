//! The agents that speak the Agent Client Protocol (version 1): JSON-RPC, one object per line.
//! What the protocol cannot say (a message into a turn that runs, a list of what goes on in the
//! background, words with a no) this side does not offer. Files and commands stay the agent's own
//! business: a request to do them here is refused.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::changes::same_place;
use crate::claude::{also, choice, visible};
use crate::engine::{Engine, Message};
use crate::model::*;
use crate::page;
use crate::picture::{self, Picture};
use crate::tool;
use trunkr_core::path_links::is_under;

/// Longer than this, a request is refused: nobody could read what is asked.
const MAX_ASK: usize = 512 * 1024;
/// At most this many entries of one of its lists.
const MAX_LIST: usize = 2048;
/// At most this many places of one call.
const MAX_PLACES: usize = 256;
/// The error that asks for a sign-in.
const SIGN_IN: i64 = -32000;
/// The no of a question that offers none: it is taken as not answered.
const NOT_NOW: &str = "trunkr:cancel";
const AGAIN: &str = "Not asked again for what the agent counts as the same";
const SAYS_NOTHING: &str = "It did not say what it wants to do";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Initialize,
    SignIn,
    New,
    Load,
    Prompt,
    /// Model, effort and mode before.
    Set(Option<String>, Option<String>, Option<String>),
}

/// How something is switched: a config option by its id, or a request of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Switch {
    Option(String),
    Own,
}

struct Open {
    /// Our number for it.
    number: u64,
    /// The request's id, and what it says.
    id: Value,
    params: Value,
}

/// What a call said that it is to do.
#[derive(Clone, Default)]
struct Said {
    kind: String,
    input: Value,
    places: Vec<String>,
}

impl Said {
    /// Takes in what `u` says anew. An input that says nothing leaves the one before.
    fn hears(&mut self, u: &Value) {
        if let Some(kind) = tool::text(u, "kind") {
            self.kind = kind.to_owned();
        }
        if let Some(Value::Object(more)) = u.get("rawInput") {
            match &mut self.input {
                Value::Object(all) => all.extend(more.clone()),
                input => *input = Value::Object(more.clone()),
            }
        }
        let places = list(u, "locations").filter_map(|l| tool::text(l, "path"));
        let places: Vec<String> = places.take(MAX_PLACES).map(str::to_owned).collect();
        if !places.is_empty() {
            self.places = places;
        }
    }

    /// All that call `about` is to do from `folder`, as far as it is known: `title` where it told
    /// nothing else. Empty: nothing is known.
    fn what(&self, about: &mut Tool, title: String, folder: &str) -> String {
        let text_keys = || tool::OLD.iter().chain(&tool::NEW).chain(&["content"]);
        if about.kind == ToolKind::Edit {
            // Its own words, where nothing else tells the lines.
            if about.changes.is_empty()
                && text_keys().any(|key| self.input.get(key).is_some_and(Value::is_string))
            {
                about.changes.extend(tool::input_changes(&self.input));
            }
            if self.kind == "delete" {
                let stays = about.changes.iter_mut().filter(|c| c.moved_to.is_none());
                stays.for_each(|c| c.fate = Fate::Deleted);
            }
        }
        let same = |a: &str, b: &str| same_place(a, b, Some(folder));
        let here = |at: &str| at == "." || same(at, folder);
        let changes = &about.changes;
        let named = |at: &str| {
            changes
                .iter()
                .any(|c| same(at, &c.path) || c.moved_to.as_ref().is_some_and(|to| same(at, to)))
        };
        let (mut lines, mut rest) =
            (Vec::new(), self.input.as_object().cloned().unwrap_or_default());
        // Every place it speaks of that nothing else here names, and that is no usual one.
        let spoken = |at: &str| rest.values().filter_map(Value::as_str).any(|said| same(at, said));
        let usual = |at: &str| here(at) || about.kind != ToolKind::Edit && is_under(at, folder);
        let places = self.places.iter().filter(|at| !usual(at) && !named(at) && !spoken(at));
        let places: Vec<String> = places.map(|at| format!("At: {at}")).collect();
        match about.kind {
            ToolKind::Shell if !about.detail.is_empty() => {
                lines.push(about.detail.clone());
                for key in ["command", "description", "timeout"] {
                    rest.remove(key);
                }
                for key in ["cwd", "workdir", "directory", "dir_path"] {
                    match rest.get(key).and_then(Value::as_str) {
                        Some(at) if here(at) => drop(rest.remove(key)),
                        Some(at) => {
                            lines.push(format!("In: {at}"));
                            rest.remove(key);
                        }
                        None => {}
                    }
                }
            }
            ToolKind::Edit if !changes.is_empty() => {
                lines.extend(tool::places(changes));
                let files = files_of(&self.input).is_some();
                for key in tool::PATHS {
                    // Where it names several files, this is a list of them.
                    if files || rest.get(key).and_then(Value::as_str).is_some_and(named) {
                        rest.remove(key);
                    }
                }
                if files {
                    rest.remove("files");
                }
                // They are drawn, line by line.
                let drawn = ["edits", "diff", "patch", "patchText", "description"];
                text_keys().chain(&drawn).for_each(|key| drop(rest.remove(*key)));
            }
            _ if !rest.is_empty() => {
                lines.push(serde_json::to_string_pretty(&rest).unwrap_or_default());
                rest.clear();
            }
            _ => {}
        }
        lines.push(also(&Value::Object(rest), &[]));
        lines.retain(|line| !line.is_empty());
        if lines.is_empty() && !title.is_empty() {
            lines.push(title);
        }
        lines.extend(places);
        lines.join("\n")
    }
}

/// The files a patch is about, where the agent tells each on its own.
fn files_of(input: &Value) -> Option<Vec<FileChange>> {
    let file = |f: &Value| {
        let path = tool::text(f, "filePath")?;
        let change = tool::unified(path, f.get("patch")?.as_str()?);
        let fate = match str_of(f, "type") {
            "delete" => Fate::Deleted,
            "add" => Fate::Written,
            _ => Fate::Stays,
        };
        Some(tool::moved(FileChange { fate, ..change }, tool::text(f, "movePath")))
    };
    let all = input.get("files")?.as_array().filter(|all| !all.is_empty())?;
    let mut files = all.iter().take(MAX_PLACES).map(file).collect::<Option<Vec<_>>>()?;
    if all.len() > MAX_PLACES
        && let Some(last) = files.last_mut()
    {
        last.cut = true;
    }
    Some(files)
}

pub struct Acp {
    chat: Chat,
    now: u64,
    out: Vec<String>,
    next: u64,
    calls: HashMap<u64, Call>,
    /// The permission questions that wait.
    open: Vec<Open>,
    /// What the calls that run said they are to do: a question about one often only names it.
    said: HashMap<String, Said>,
    folder: String,
    resume: Option<String>,
    /// What came with the greeting: whether it takes pictures, loads or only resumes.
    images: bool,
    loads: bool,
    resumes: bool,
    /// Ways to sign in.
    methods: Vec<Choice>,
    /// The history comes in again.
    loading: bool,
    /// Whether it heard [`page::NOTE`]: with the first message, as nothing else goes to it. Or it is
    /// not to.
    told: bool,
    model: Option<Switch>,
    mode: Option<Switch>,
    effort: Option<Switch>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten().take(MAX_LIST)
}

impl Acp {
    /// Talks about `folder`. `resume`: the conversation it goes on with.
    pub fn new(folder: &str, resume: Option<&str>) -> Acp {
        let mut acp = Acp {
            chat: Chat { cwd: Some(folder.to_owned()), ..Chat::default() },
            now: 0,
            out: Vec::new(),
            next: 0,
            calls: HashMap::new(),
            open: Vec::new(),
            said: HashMap::new(),
            folder: folder.to_owned(),
            resume: resume.map(str::to_owned),
            images: false,
            loads: false,
            resumes: false,
            methods: Vec::new(),
            loading: false,
            told: resume.is_some(),
            model: None,
            mode: None,
            effort: None,
        };
        acp.request(
            Call::Initialize,
            "initialize",
            json!({"protocolVersion": 1,
                "clientCapabilities":
                    {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
                "clientInfo": {"name": "trunkr", "title": "Trunkr",
                    "version": env!("CARGO_PKG_VERSION")}}),
        );
        acp
    }

    /// The user wants no pages: it hears nothing of them.
    pub fn without_pages(self) -> Acp {
        Acp { told: true, ..self }
    }

    fn at(&self) -> Option<u64> {
        (self.now > 0).then_some(self.now)
    }

    fn write(&mut self, mut m: Value) {
        m["jsonrpc"] = json!("2.0");
        self.out.push(m.to_string());
    }

    fn request(&mut self, call: Call, method: &str, params: Value) {
        self.next += 1;
        self.calls.insert(self.next, call);
        self.write(json!({"id": self.next, "method": method, "params": params}));
    }

    fn session(&self) -> &str {
        self.chat.session.as_deref().unwrap_or_default()
    }

    fn begin_session(&mut self) {
        let mut p = json!({"cwd": self.folder, "mcpServers": []});
        let Some(id) = self.resume.clone() else {
            return self.request(Call::New, "session/new", p);
        };
        p["sessionId"] = json!(id);
        if self.loads {
            // What it says before it answers belongs to this conversation already.
            (self.loading, self.chat.session) = (true, Some(id));
            self.request(Call::Load, "session/load", p);
        } else if self.resumes {
            self.chat.session = Some(id);
            self.request(Call::Load, "session/resume", p);
        } else {
            let at = self.at();
            self.chat.over(at, "It cannot go on with an older conversation here");
        }
    }

    // ---- what it answers ----------------------------------------------------------------------

    fn answered(&mut self, m: &Value) {
        let Some(call) = m.get("id").and_then(Value::as_u64).and_then(|id| self.calls.remove(&id))
        else {
            return;
        };
        if let Some(error) = m.get("error") {
            return self.failed(call, error);
        }
        let v = m.get("result").unwrap_or(&Value::Null);
        match call {
            Call::Initialize => {
                let has = |path: &str| v.pointer(path).is_some_and(|c| !c.is_null());
                let yes = |path: &str| v.pointer(path).and_then(Value::as_bool) == Some(true);
                self.images = yes("/agentCapabilities/promptCapabilities/image");
                self.loads = yes("/agentCapabilities/loadSession");
                self.resumes = has("/agentCapabilities/sessionCapabilities/resume");
                self.methods = list(v, "authMethods")
                    // One that wants a terminal or a variable is nothing a click can do.
                    .filter(|a| matches!(str_of(a, "type"), "" | "agent"))
                    .filter_map(|a| {
                        let id = tool::text(a, "id").filter(|id| id_ok(id))?;
                        let about = tool::text(a, "description").map(line);
                        Some(choice(id, &line(tool::text(a, "name").unwrap_or(id)), about, true))
                    })
                    .take(16)
                    .collect();
                self.begin_session();
            }
            Call::SignIn => {
                self.chat.signed_out = false;
                self.begin_session();
            }
            Call::New => match tool::text(v, "sessionId").filter(|id| id_ok(id)) {
                Some(id) => {
                    self.chat.session = Some(id.to_owned());
                    self.settings(v);
                    self.chat.phase = Phase::Ready;
                }
                None => {
                    let at = self.at();
                    self.chat.over(at, "It started no conversation");
                }
            },
            Call::Load => {
                self.close_turn(Outcome::Done);
                self.loading = false;
                self.settings(v);
                self.chat.phase = Phase::Ready;
            }
            Call::Prompt => {
                let at = self.at();
                let outcome = match str_of(v, "stopReason") {
                    "cancelled" => Outcome::Stopped,
                    "refusal" => {
                        self.chat.notice(at, "The agent refused to answer", Level::Error);
                        Outcome::Failed
                    }
                    "max_tokens" | "max_turn_requests" => {
                        self.chat.notice(at, "It broke off: the turn got too long", Level::Warning);
                        Outcome::Failed
                    }
                    _ => Outcome::Done,
                };
                self.turn_over(outcome);
            }
            Call::Set(..) => self.settings(v),
        }
    }

    fn failed(&mut self, call: Call, error: &Value) {
        let at = self.at();
        let mut why = line(str_of(error, "message"));
        // "Internal error" says nothing; what comes with it may.
        let data = error.get("data").unwrap_or(&Value::Null);
        let more = data.as_str().or_else(|| tool::text(data, "details"));
        let more = more.or_else(|| tool::text(data, "message")).map(line);
        if let Some(more) = more.filter(|m| !why.contains(m.as_str())) {
            why = if why.is_empty() { more } else { format!("{why}: {more}") };
        }
        if why.is_empty() {
            why = "It did not work".into();
        }
        let sign_in = error.get("code").and_then(Value::as_i64) == Some(SIGN_IN);
        match call {
            Call::New | Call::Load if sign_in => {
                self.loading = false;
                self.chat.signed_out = true;
                self.ask_sign_in();
            }
            Call::SignIn => {
                self.chat.notice(at, &why, Level::Error);
                self.ask_sign_in();
            }
            Call::Initialize | Call::New | Call::Load => self.chat.over(at, &why),
            Call::Prompt => {
                self.chat.signed_out |= sign_in;
                self.chat.notice(at, &why, Level::Error);
                self.turn_over(Outcome::Failed);
            }
            Call::Set(model, effort, mode) => {
                (self.chat.model, self.chat.effort, self.chat.mode) = (model, effort, mode);
                self.chat.notice(at, &why, Level::Warning);
            }
        }
    }

    fn ask_sign_in(&mut self) {
        if !self.methods.is_empty() {
            self.chat.ask(None, AskKind::SignIn { choices: self.methods.clone() });
        }
    }

    fn close_turn(&mut self, outcome: Outcome) {
        let at = self.at();
        self.said.clear();
        self.chat.thread.end(at, outcome);
        // A subagent lives inside its turn.
        for task in self.chat.tasks.iter_mut().filter(|t| t.status.runs()) {
            task.status = TaskStatus::Stopped;
            task.ended = at;
        }
    }

    fn turn_over(&mut self, outcome: Outcome) {
        self.close_turn(outcome);
        self.drop_asks();
        self.chat.live = Live::Thinking;
        if !matches!(self.chat.phase, Phase::Ended(_)) {
            self.chat.phase = Phase::Ready;
        }
    }

    /// Every question that is open is taken as not answered, as the protocol wants it after a stop.
    fn drop_asks(&mut self) {
        for Open { number, id, .. } in std::mem::take(&mut self.open) {
            self.chat.asks.retain(|a| a.number != number);
            self.write(json!({"id": id, "result": {"outcome": {"outcome": "cancelled"}}}));
        }
    }

    // ---- what can be switched -----------------------------------------------------------------

    fn settings(&mut self, v: &Value) {
        if let Some(modes) = v.get("modes").filter(|m| !m.is_null()) {
            self.chat.modes = list(modes, "availableModes")
                .filter_map(|m| mode(tool::text(m, "id")?, m))
                .collect();
            self.chat.mode = tool::text(modes, "currentModeId").map(str::to_owned);
            self.mode = Some(Switch::Own);
        }
        if let Some(models) = v.get("models").filter(|m| !m.is_null()) {
            self.chat.models = list(models, "availableModels")
                .filter_map(|m| model(tool::text(m, "modelId")?, m))
                .collect();
            self.chat.model = tool::text(models, "currentModelId").map(str::to_owned);
            self.model = Some(Switch::Own);
        }
        for o in list(v, "configOptions") {
            let Some(id) = tool::text(o, "id").filter(|id| id_ok(id)) else { continue };
            let now = tool::text(o, "currentValue").map(str::to_owned);
            // In groups, or not.
            let options = list(o, "options").flat_map(|v| match v.get("options") {
                Some(_) => list(v, "options").collect(),
                None => vec![v],
            });
            let options = options.filter_map(|v| Some((tool::text(v, "value")?, v)));
            let switch = Some(Switch::Option(id.to_owned()));
            match tool::text(o, "category").unwrap_or(id) {
                "model" => {
                    self.chat.models = options.filter_map(|(id, v)| model(id, v)).collect();
                    (self.chat.model, self.model) = (now, switch);
                }
                "mode" => {
                    self.chat.modes = options.filter_map(|(id, v)| mode(id, v)).collect();
                    (self.chat.mode, self.mode) = (now, switch);
                }
                "thought_level" => {
                    let efforts: Vec<String> = options.map(|(id, _)| id.to_owned()).collect();
                    // The protocol has them for the model in use alone.
                    if let Some(now) = self.chat.model.clone()
                        && let Some(m) = self.chat.models.iter_mut().find(|m| m.id == now)
                    {
                        m.efforts = efforts;
                    }
                    (self.chat.effort, self.effort) = (now, switch);
                }
                _ => {}
            }
        }
    }

    fn switch(&mut self, how: Switch, own: (&str, &str), value: &str) {
        let was =
            Call::Set(self.chat.model.clone(), self.chat.effort.clone(), self.chat.mode.clone());
        let session = self.session().to_owned();
        self.chat.revision += 1;
        match how {
            Switch::Option(id) => self.request(
                was,
                "session/set_config_option",
                json!({"sessionId": session, "configId": id, "value": value}),
            ),
            Switch::Own => {
                let mut p = json!({"sessionId": session});
                p[own.1] = json!(value);
                self.request(was, own.0, p);
            }
        }
    }

    // ---- what it says -------------------------------------------------------------------------

    fn update(&mut self, u: &Value) {
        let at = self.at();
        match str_of(u, "sessionUpdate") {
            "user_message_chunk" if self.loading => self.said_before(u),
            "agent_message_chunk" => self.chunk(u, false),
            "agent_thought_chunk" => self.chunk(u, true),
            "tool_call" | "tool_call_update" => self.tool(u),
            "plan" => {
                let todo = |(n, e): (usize, &Value)| Todo {
                    id: n.to_string(),
                    text: line(str_of(e, "content")),
                    state: tool::todo_state(str_of(e, "status")),
                };
                self.chat.todos = list(u, "entries").enumerate().map(todo).collect();
            }
            "available_commands_update" => {
                let command = |c: &Value| {
                    let name = tool::text(c, "name").filter(|n| id_ok(n))?;
                    let hint = c.pointer("/input/hint").and_then(Value::as_str);
                    Some(Command {
                        name: line(name),
                        about: line(str_of(c, "description")),
                        hint: line(hint.unwrap_or_default()),
                    })
                };
                self.chat.commands = list(u, "availableCommands").filter_map(command).collect();
            }
            "current_mode_update" => {
                self.chat.mode = tool::text(u, "currentModeId").map(str::to_owned);
            }
            "config_option_update" => self.settings(u),
            "session_info_update" => {
                if let Some(title) = tool::text(u, "title") {
                    self.chat.title = Some(line(title));
                }
            }
            "usage_update" => {
                let n = |key| u.get(key).and_then(Value::as_u64);
                // Nothing used after a stop only says that nobody counted.
                if let (Some(used @ 1..), Some(size @ 1..)) = (n("used"), n("size")) {
                    self.chat.context = Some((used, size));
                }
            }
            "notice" => {
                let words = tool::text(u, "message").or_else(|| tool::text(u, "text"));
                if let Some(words) = words {
                    self.chat.notice(at, words, Level::Quiet);
                }
            }
            "compaction_update" if str_of(u, "status") == "completed" => {
                self.chat.thread.push(at, "", Kind::Compacted { before: None, after: None });
            }
            _ => {}
        }
    }

    /// A message of the user's from before: each begins a turn.
    fn said_before(&mut self, u: &Value) {
        let at = self.at();
        let key = str_of(u, "messageId").to_owned();
        let text = u.pointer("/content/text").and_then(Value::as_str).unwrap_or_default();
        let picture = u.get("content").and_then(picture::of_block);
        let text = page::without_aside(text);
        if text.is_empty() && picture.is_none() {
            return;
        }
        let last = self.chat.thread.entries().last();
        let same = last.filter(|e| e.key == key && matches!(e.kind, Kind::User { .. }));
        if let Some(id) = same.map(|e| e.id) {
            return self.chat.thread.edit(id, |e| {
                if let Kind::User { text: was, images, .. } = &mut e.kind {
                    was.push_str(prefix(text, MAX_TEXT.saturating_sub(was.len())));
                    images.extend(picture);
                }
            });
        }
        self.close_turn(Outcome::Done);
        self.chat.thread.begin(at);
        let kind =
            Kind::User { text: cut(text), images: picture.into_iter().collect(), sent: Sent::Read };
        self.chat.thread.push(at, &key, kind);
        if self.chat.title.is_none() && !text.trim().is_empty() {
            self.chat.title = Some(line(prefix(text, 80)));
        }
    }

    fn chunk(&mut self, u: &Value, thought: bool) {
        let at = self.at();
        let key = str_of(u, "messageId").to_owned();
        let more = u.pointer("/content/text").and_then(Value::as_str).unwrap_or_default();
        let thread = &mut self.chat.thread;
        let goes_on = thread.entries().last().filter(|e| {
            e.key == key
                && match e.kind {
                    Kind::Text { open, .. } => open && !thought,
                    Kind::Thought { open, .. } => open && thought,
                    _ => false,
                }
        });
        if let Some(id) = goes_on.map(|e| e.id) {
            thread.edit(id, |e| {
                if let Kind::Text { text, .. } | Kind::Thought { text, .. } = &mut e.kind {
                    text.push_str(prefix(more, MAX_TEXT.saturating_sub(text.len())));
                }
            });
        } else if !more.trim().is_empty() {
            thread.settle();
            let text = cut(more);
            let kind = if thought {
                Kind::Thought { text, open: true, ms: None }
            } else {
                Kind::Text { text, open: true }
            };
            thread.push(at, &key, kind);
        }
        self.live(if thought { Live::Thinking } else { Live::Writing });
    }

    fn live(&mut self, live: Live) {
        if self.chat.live != Live::Stopping {
            self.chat.live = live;
        }
    }

    fn tool(&mut self, u: &Value) {
        let Some(id) = tool::text(u, "toolCallId").filter(|id| id_ok(id)).map(str::to_owned) else {
            return;
        };
        let at = self.at();
        if let Some(todos) = u.get("rawInput").and_then(tool::todos) {
            self.chat.todos = todos;
        }
        let thread = &mut self.chat.thread;
        if !thread.edit_tool(&id, |t| read_call(t, u)) {
            thread.settle();
            let mut call = Tool::new(&id, tool::text(u, "title").unwrap_or("Tool"));
            read_call(&mut call, u);
            thread.push(at, &id, Kind::Tool(call));
        }
        if matches!(str_of(u, "status"), "completed" | "failed" | "cancelled") {
            self.said.remove(&id);
        } else {
            self.said.entry(id.clone()).or_default().hears(u);
            self.ask_anew(&id);
        }
        self.live(Live::Thinking);
        self.subagent(&id, u);
    }

    /// A call that is a subagent also stands in the list of them: all there is to see is what it
    /// was asked and what it brought back.
    fn subagent(&mut self, id: &str, u: &Value) {
        let at = self.at();
        let input = u.get("rawInput").unwrap_or(&Value::Null);
        if let Some(role) = tool::text(input, "subagent_type")
            && self.chat.task(id).is_none()
        {
            let mut thread = Thread::default();
            thread.begin(at);
            if let Some(prompt) = tool::text(input, "prompt") {
                let kind = Kind::User { text: cut(prompt), images: Vec::new(), sent: Sent::Read };
                thread.push(at, "", kind);
            }
            self.chat.add_task(Task {
                id: id.to_owned(),
                tool: Some(id.to_owned()),
                parent: None,
                kind: TaskKind::Agent,
                title: line(tool::text(input, "description").unwrap_or("Subagent")),
                role: Some(line(role)),
                status: TaskStatus::Running,
                background: false,
                now: String::new(),
                started: at,
                ended: None,
                tokens: None,
                calls: None,
                flow: None,
                step_of: None,
                thread,
                output: String::new(),
                output_cut: false,
                result: None,
            });
        }
        let Some(call) = self.chat.thread.tool(id).cloned() else { return };
        let Some(task) = self.chat.task_mut(id).filter(|t| t.status.runs()) else { return };
        let (status, outcome) = match call.status {
            ToolStatus::Running => return,
            ToolStatus::Done => (TaskStatus::Done, Outcome::Done),
            ToolStatus::Failed => (TaskStatus::Failed, Outcome::Failed),
            ToolStatus::Stopped => (TaskStatus::Stopped, Outcome::Stopped),
        };
        (task.status, task.ended) = (status, at);
        if !call.output.is_empty() {
            task.thread.push(at, "", Kind::Text { text: call.output.clone(), open: false });
            task.result = Some(call.output);
        }
        task.thread.end(at, outcome);
    }

    // ---- what it asks -------------------------------------------------------------------------

    fn asked(&mut self, id: &Value, method: &str, p: &Value) {
        let no = |code: i64, why: &str| json!({"id": id, "error": {"code": code, "message": why}});
        if method != "session/request_permission" {
            return self.write(no(-32601, "Not supported"));
        }
        if p.to_string().len() > MAX_ASK {
            return self.write(no(-32602, "Too long to show to the user"));
        }
        let Some(kind) = self.question(p) else {
            return self.write(no(-32602, "Too long to show to the user"));
        };
        match self.chat.ask(None, kind) {
            Some(number) => self.open.push(Open { number, id: id.clone(), params: p.clone() }),
            None => self.write(no(-32603, "Too many questions are open")),
        }
    }

    /// The question `p` with all that is known of the call it is about; `None`: too long to show.
    fn question(&self, p: &Value) -> Option<AskKind> {
        let call = p.get("toolCall").unwrap_or(&Value::Null);
        let id = str_of(call, "toolCallId");
        // What the call said before counts too: a question may only name it.
        let about = self.chat.thread.tool(id).cloned();
        let mut about = about.unwrap_or_else(|| Tool::new("ask", "Tool"));
        read_call(&mut about, call);
        let mut said = self.said.get(id).cloned().unwrap_or_default();
        said.hears(call);
        if about.detail.len() >= MAX_TEXT || said.input.to_string().len() > MAX_ASK {
            return None;
        }
        let title = tool::text(call, "title").unwrap_or(&about.title).to_owned();
        let what = said.what(&mut about, title, &self.folder);
        let mut choices: Vec<Choice> = list(p, "options")
            .take(16)
            .filter_map(|o| {
                let id = tool::text(o, "optionId").filter(|id| id_ok(id))?;
                let (kind, name) = (str_of(o, "kind"), tool::text(o, "name").unwrap_or(id));
                let label = line(name);
                let whole = (label != name.trim()).then(|| visible(name));
                let always = (kind == "allow_always").then(|| AGAIN.to_owned());
                let about: Vec<String> = whole.into_iter().chain(always).collect();
                let about = (!about.is_empty()).then(|| about.join("\n"));
                // Only what surely is a no may be pressed unread.
                Some(choice(id, &label, about, !kind.starts_with("reject")))
            })
            // Nobody can say yes to what does not show.
            .filter(|choice| !choice.allows || !what.is_empty())
            .collect();
        if choices.iter().all(|c| c.allows) {
            choices.push(choice(NOT_NOW, "Deny", None, false));
        }
        let changes = &about.changes;
        let title = match (about.kind, said.kind.as_str()) {
            (ToolKind::Shell, _) => "Run this command?".to_owned(),
            (ToolKind::Edit, "move") if changes.iter().all(|c| c.moved_to.is_none()) => {
                "Move this file?".to_owned()
            }
            (ToolKind::Edit, "delete") if changes.is_empty() => "Delete this file?".to_owned(),
            (ToolKind::Edit, _) if changes.is_empty() => "Change this file?".to_owned(),
            (ToolKind::Edit, _) => tool::asks(changes).to_owned(),
            (ToolKind::Read, _) => "Read this?".to_owned(),
            (ToolKind::Web, _) => "Open this?".to_owned(),
            _ if about.title.is_empty() => "Allow this?".to_owned(),
            _ => format!("Allow {}?", about.title),
        };
        // What the agent says in words about it.
        let words = list(call, "content").filter(|c| str_of(c, "type") == "content");
        let words = words.filter_map(|c| c.pointer("/content/text").and_then(Value::as_str));
        let words = words.map(str::trim).filter(|text| !text.is_empty() && !what.contains(text));
        let words = words.map(visible).collect::<Vec<_>>().join("\n");
        Some(AskKind::Permission {
            kind: about.kind,
            title,
            what: if what.is_empty() { SAYS_NOTHING.into() } else { visible(&what) },
            reason: (!words.is_empty()).then_some(words),
            changes: about.changes,
            choices,
            words: false,
        })
    }

    /// More came of call `id`: a question about it that waits says so, and is a new one then. What
    /// was read of the old one is no yes to this.
    fn ask_anew(&mut self, id: &str) {
        for at in 0..self.open.len() {
            let Open { number, params, .. } = &self.open[at];
            if params.pointer("/toolCall/toolCallId").and_then(Value::as_str) != Some(id) {
                continue;
            }
            let (was, now) = (*number, self.question(params));
            let Some(ask) = self.chat.asks.iter_mut().find(|ask| ask.number == was) else {
                continue;
            };
            match now {
                Some(now) if now == ask.kind => {}
                Some(now) => {
                    self.chat.last_ask += 1;
                    (ask.number, ask.kind) = (self.chat.last_ask, now);
                    self.open[at].number = ask.number;
                }
                // What came is too long to show: it cannot be agreed to.
                None => {
                    if let AskKind::Permission { choices, .. } = &mut ask.kind {
                        choices.retain(|choice| !choice.allows);
                    }
                }
            }
        }
    }
}

impl Engine for Acp {
    fn chat(&self) -> &Chat {
        &self.chat
    }

    fn chat_mut(&mut self) -> &mut Chat {
        &mut self.chat
    }

    fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    fn receive(&mut self, line: &str) {
        let Ok(m) = serde_json::from_str::<Value>(line) else { return };
        if matches!(self.chat.phase, Phase::Ended(_)) || !m.is_object() {
            return;
        }
        self.chat.revision += 1;
        let p = m.get("params").unwrap_or(&Value::Null);
        match (m.get("method").and_then(Value::as_str), m.get("id")) {
            (Some(method), Some(id)) => self.asked(id, method, p),
            (Some("session/update"), None) => {
                // Another session is a subagent's, whose call says what there is to say.
                if self.chat.session.is_none() || str_of(p, "sessionId") == self.session() {
                    self.update(p.get("update").unwrap_or(&Value::Null));
                }
            }
            (Some(_), None) => {}
            (None, _) => self.answered(&m),
        }
    }

    fn take_out(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    fn send(&mut self, message: Message) {
        if self.chat.phase != Phase::Ready {
            return;
        }
        let at = self.at();
        let text = message.text.trim();
        let pictures = message.images.iter().filter(|_| self.images);
        let mut prompt: Vec<Value> = pictures
            .map(|i| json!({"type": "image", "mimeType": i.mime, "data": &*i.base64}))
            .collect();
        let images = message.images.iter().filter(|_| self.images).map(Picture::from).collect();
        if !text.is_empty() {
            prompt.push(json!({"type": "text", "text": text}));
        }
        if prompt.is_empty() {
            return;
        }
        // A command stands alone, or the agent may not take it for one.
        if !self.told && !text.starts_with('/') {
            self.told = true;
            prompt.push(json!({"type": "text", "text": page::aside()}));
        }
        self.chat.thread.begin(at);
        (self.chat.phase, self.chat.live) = (Phase::Working, Live::Thinking);
        self.chat.signed_out = false;
        let kind = Kind::User { text: cut(text), images, sent: Sent::Read };
        self.chat.thread.push(at, "", kind);
        if self.chat.title.is_none() && !text.is_empty() {
            self.chat.title = Some(line(prefix(text, 80)));
        }
        self.chat.revision += 1;
        let session = self.session().to_owned();
        self.request(
            Call::Prompt,
            "session/prompt",
            json!({"sessionId": session, "prompt": prompt}),
        );
    }

    fn steers(&self) -> bool {
        false
    }

    fn takes_images(&self) -> bool {
        self.images
    }

    fn interrupt(&mut self) {
        if !self.chat.working() || self.chat.live == Live::Stopping {
            return;
        }
        self.chat.live = Live::Stopping;
        self.chat.revision += 1;
        let p = json!({"sessionId": self.session()});
        self.write(json!({"method": "session/cancel", "params": p}));
        self.drop_asks();
    }

    fn answer(&mut self, number: u64, answer: Answer) {
        let Some(ask) = self.chat.asks.iter().find(|a| a.number == number).cloned() else { return };
        let at = self.at();
        if let AskKind::SignIn { choices } = &ask.kind {
            let Answer::Choice { id, .. } = answer else { return };
            if choices.iter().any(|c| c.id == id) {
                self.chat.asks.retain(|a| a.number != number);
                self.chat.revision += 1;
                self.request(Call::SignIn, "authenticate", json!({"methodId": id}));
            }
            return;
        }
        let AskKind::Permission { choices, what, .. } = &ask.kind else { return };
        let Some(open) = self.open.iter().position(|o| o.number == number) else { return };
        let what = tool::command_line(what);
        let (outcome, receipt) = match answer {
            Answer::Choice { id, .. } => {
                let Some(choice) = choices.iter().find(|c| c.id == id) else { return };
                let said = if choice.allows { "Allowed" } else { "Denied" };
                let outcome = if id == NOT_NOW {
                    json!({"outcome": "cancelled"})
                } else {
                    json!({"outcome": "selected", "optionId": id})
                };
                (outcome, format!("{said}: {what}"))
            }
            Answer::Dismiss => (json!({"outcome": "cancelled"}), "Not answered".to_owned()),
            Answer::Questions(_) => return,
        };
        let request = self.open.remove(open).id;
        self.chat.asks.retain(|a| a.number != number);
        self.write(json!({"id": request, "result": {"outcome": outcome}}));
        self.chat.thread.settle();
        self.chat.notice(at, &receipt, Level::Quiet);
        self.chat.revision += 1;
    }

    fn set_model(&mut self, id: &str) {
        let known = self.chat.models.iter().any(|m| m.id == id);
        if let Some(how) = self.model.clone().filter(|_| known) {
            self.switch(how, ("session/set_model", "modelId"), id);
            self.chat.model = Some(id.to_owned());
        }
    }

    fn set_effort(&mut self, effort: &str) {
        let known = self.chat.model_now().is_some_and(|m| m.efforts.iter().any(|e| e == effort));
        if let Some(how @ Switch::Option(_)) = self.effort.clone().filter(|_| known) {
            self.switch(how, ("", ""), effort);
            self.chat.effort = Some(effort.to_owned());
        }
    }

    fn set_mode(&mut self, id: &str) {
        let known = self.chat.modes.iter().any(|m| m.id == id);
        if let Some(how) = self.mode.clone().filter(|_| known) {
            self.switch(how, ("session/set_mode", "modeId"), id);
            self.chat.mode = Some(id.to_owned());
        }
    }

    fn exited(&mut self, why: &str) {
        let at = self.at();
        self.open.clear();
        self.chat.over(at, why);
        self.chat.revision += 1;
    }
}

fn mode(id: &str, v: &Value) -> Option<Mode> {
    // The protocol does not say which one asks for nothing; their names do.
    let plain = id.to_ascii_lowercase();
    let full = ["yolo", "bypass", "full", "skip-permissions", "dangerous"];
    id_ok(id).then(|| Mode {
        id: id.to_owned(),
        name: line(tool::text(v, "name").unwrap_or(id)),
        about: line(str_of(v, "description")),
        full: full.iter().any(|f| plain.contains(f)),
        restarts: false,
    })
}

fn model(id: &str, v: &Value) -> Option<Model> {
    id_ok(id).then(|| Model {
        id: id.to_owned(),
        resolved: id.to_owned(),
        name: line(tool::text(v, "name").unwrap_or(id)),
        about: line(str_of(v, "description")),
        efforts: Vec::new(),
    })
}

/// Adds what `u` says of a call to `t`: every update names only what is new.
fn read_call(t: &mut Tool, u: &Value) {
    match str_of(u, "kind") {
        "execute" => t.kind = ToolKind::Shell,
        "edit" | "delete" | "move" => t.kind = ToolKind::Edit,
        "read" => t.kind = ToolKind::Read,
        "search" => t.kind = ToolKind::Search,
        "fetch" => t.kind = ToolKind::Web,
        _ => {}
    }
    let input = u.get("rawInput").unwrap_or(&Value::Null);
    if tool::text(input, "subagent_type").is_some() {
        t.kind = ToolKind::Agent;
    } else if input.get("todos").is_some_and(Value::is_array) {
        t.kind = ToolKind::Todo;
    }
    if let Some(title) = tool::text(u, "title") {
        t.title = line(title);
    }
    let command = tool::text(input, "command");
    if let Some(command) = command.filter(|_| t.kind == ToolKind::Shell) {
        t.title = tool::command_line(command);
        t.detail = cut(command);
    } else if let Some(prompt) = tool::text(input, "prompt") {
        t.title = line(tool::text(input, "description").unwrap_or(&t.title));
        t.detail = cut(prompt);
    }
    match str_of(u, "status") {
        "pending" | "in_progress" => t.status = ToolStatus::Running,
        "completed" => t.status = ToolStatus::Done,
        "failed" => t.status = ToolStatus::Failed,
        "cancelled" => t.status = ToolStatus::Stopped,
        _ => {}
    }
    let mut changes = Vec::new();
    let mut texts = Vec::new();
    for c in list(u, "content") {
        match str_of(c, "type") {
            "diff" => {
                let lines = tool::between(str_of(c, "oldText"), str_of(c, "newText"));
                let change = tool::change(str_of(c, "path"), lines);
                let fate = match c.pointer("/_meta/kind").and_then(Value::as_str) {
                    Some("delete") => Fate::Deleted,
                    // It knows of no text before.
                    _ if c.get("oldText").is_none_or(Value::is_null) => Fate::Written,
                    _ => Fate::Stays,
                };
                changes.push(FileChange { fate, ..change });
            }
            "content" => texts.extend(c.pointer("/content/text").and_then(Value::as_str)),
            _ => {}
        }
    }
    let path = ["filePath", "filepath", "file_path", "path"];
    let path = path.iter().find_map(|k| tool::text(input, k));
    let path = path.or_else(|| list(u, "locations").find_map(|l| tool::text(l, "path")));
    if t.kind == ToolKind::Edit {
        if let Some(files) = files_of(input) {
            changes = files;
        }
        if changes.is_empty()
            && let Some(path) = path
        {
            let diff = tool::text(input, "diff").map(|d| tool::unified(path, d));
            // The whole text only shows what is written, not what was there.
            let whole = || Some(tool::written(path, tool::text(input, "content")?));
            let new = diff.or_else(|| whole().filter(|_| t.changes.is_empty()));
            changes.extend(new);
        }
        if !changes.is_empty() {
            t.changes = changes;
        }
        match t.changes.as_slice() {
            [] => {}
            all => t.title = tool::changed(all, all.len()),
        }
    } else if t.kind == ToolKind::Read
        && let Some(path) = path
    {
        t.title = line(path);
    }
    if !texts.is_empty() {
        t.set_output(texts.join("\n").trim_end_matches(['\r', '\n']));
    }
    if let Some(code) = u.pointer("/rawOutput/metadata/exit").and_then(Value::as_i64) {
        t.exit = i32::try_from(code).ok();
        if code != 0 && t.status == ToolStatus::Done {
            t.status = ToolStatus::Failed;
        }
    }
}
