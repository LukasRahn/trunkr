//! One ACP session from the client's side, without IO: [`Session::receive`] takes the agent's
//! lines, the calls (prompt, cancel, an answer) change it, and [`Session::take_out`] hands the
//! lines to write. So `cargo test` runs the whole protocol against a scripted agent.
//!
//! The order: `initialize` (protocol 1, no `fs`, no `terminal`: the agent uses its own file
//! access and shell), then `session/new` in the pane's folder. An agent that wants a sign-in first
//! answers that with `auth_required`; the user picks one of its methods (`authenticate`), and
//! `session/new` is asked again. A prompt typed before the session stands waits for it.

use std::collections::{HashMap, VecDeque};

use manifold_core::sftp::visible_name;
use serde_json::{Value, json};

use crate::rpc::{self, AUTH_REQUIRED, Incoming, METHOD_NOT_FOUND, RpcError};
use crate::transcript::{
    Entry, MAX_ID, MAX_ITEMS, MAX_NAME, MAX_NOTE, ToolContent, ToolKind, Transcript, cut, id_of,
    line,
};

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;
/// At most this many permissions wait for the user; one more is refused, as after a Stop.
pub const MAX_ASKS: usize = 16;

/// Where the session stands, as the pane shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The agent starts, or the session is being made.
    Starting,
    /// The agent wants a sign-in first: one of [`Session::auth_methods`].
    SignIn,
    Ready,
    /// A prompt is being answered.
    Working,
    /// The agent is gone, or this client cannot talk to it; why.
    Ended(String),
}

/// What the pane's header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Working,
    /// Blocked on the user: a permission to answer, or a sign-in.
    Waiting,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl OptionKind {
    pub fn allows(self) -> bool {
        matches!(self, OptionKind::AllowOnce | OptionKind::AllowAlways)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: OptionKind,
}

/// The agent asks before a step: which tool call, and the answers it offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    rpc_id: Value,
    /// This session's number for it, never used twice (unlike an agent's rpc id).
    pub number: u64,
    pub tool_call: String,
    /// The agent's words for the call, one line.
    pub title: String,
    pub kind: ToolKind,
    /// What it acts on: the first file it changes, else the command it runs.
    pub detail: Option<String>,
    pub options: Vec<PermissionOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    Initialize,
    Authenticate,
    NewSession,
    Prompt,
    SetMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub id: String,
    pub name: String,
}

pub struct Session {
    cwd: String,
    phase: Phase,
    session_id: Option<String>,
    next_id: u64,
    calls: HashMap<u64, Call>,
    out: Vec<String>,
    transcript: Transcript,
    asks: VecDeque<Ask>,
    /// The number of the last ask.
    last_ask: u64,
    auth_methods: Vec<AuthMethod>,
    agent_title: Option<String>,
    modes: Vec<Mode>,
    /// Typed before the session stood.
    waiting_prompt: Option<String>,
    /// A cancel went out and the agent has not ended the turn yet.
    cancelling: bool,
    /// What `session/new` offers the agent (ACP `McpServer`s): Manifold's tools, or nothing.
    mcp_servers: Vec<Value>,
}

impl Session {
    /// A session in folder `cwd` (absolute); its first line, `initialize`, is in the outbox.
    pub fn start(cwd: &str, client_version: &str) -> Session {
        let mut s = Session {
            cwd: cwd.to_owned(),
            phase: Phase::Starting,
            session_id: None,
            next_id: 0,
            calls: HashMap::new(),
            out: Vec::new(),
            transcript: Transcript::default(),
            asks: VecDeque::new(),
            last_ask: 0,
            auth_methods: Vec::new(),
            agent_title: None,
            modes: Vec::new(),
            waiting_prompt: None,
            cancelling: false,
            mcp_servers: Vec::new(),
        };
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
            },
            "clientInfo": {"name": "manifold", "title": "Manifold", "version": client_version},
        });
        s.request(Call::Initialize, "initialize", params);
        s
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn status(&self) -> Status {
        match &self.phase {
            Phase::Starting => Status::Starting,
            Phase::SignIn => Status::Waiting,
            Phase::Ready => Status::Ready,
            Phase::Working if !self.asks.is_empty() => Status::Waiting,
            Phase::Working => Status::Working,
            Phase::Ended(_) => Status::Ended,
        }
    }

    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// The first permission the agent waits for; the others come after it.
    pub fn ask(&self) -> Option<&Ask> {
        self.asks.front()
    }

    pub fn auth_methods(&self) -> &[AuthMethod] {
        &self.auth_methods
    }

    /// The agent's name for itself (`agentInfo`).
    pub fn agent_title(&self) -> Option<&str> {
        self.agent_title.as_deref()
    }

    pub fn modes(&self) -> &[Mode] {
        &self.modes
    }

    /// The prompt typed before the session stood, which it sends once it does.
    pub fn waiting_prompt(&self) -> Option<&str> {
        self.waiting_prompt.as_deref()
    }

    /// The lines to write to the agent, in order.
    pub fn take_out(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    fn request(&mut self, call: Call, method: &str, params: Value) {
        self.next_id += 1;
        self.calls.insert(self.next_id, call);
        self.out.push(rpc::request(self.next_id, method, params));
    }

    fn end(&mut self, why: impl AsRef<str>) {
        if !matches!(self.phase, Phase::Ended(_)) {
            self.phase = Phase::Ended(cut(why.as_ref()));
            self.asks.clear();
            self.transcript.cancel_unfinished();
        }
    }

    /// The agent's process ended (`why`: its exit and its last word on stderr).
    pub fn exited(&mut self, why: &str) {
        self.end(why);
    }

    /// Sends `text` as the next prompt; false when there is no session to send it to. Before the
    /// session stands, it waits for it.
    pub fn prompt(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        match self.phase {
            Phase::Starting | Phase::SignIn if self.waiting_prompt.is_none() => {
                self.waiting_prompt = Some(text.to_owned());
                true
            }
            Phase::Ready => {
                self.send_prompt(text.to_owned());
                true
            }
            _ => false,
        }
    }

    fn send_prompt(&mut self, text: String) {
        let Some(id) = self.session_id.clone() else { return };
        let params = json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]});
        self.transcript.push(Entry::User(text));
        self.request(Call::Prompt, "session/prompt", params);
        self.phase = Phase::Working;
    }

    /// Stops the turn: `session/cancel`, and every open permission answered "cancelled", as the
    /// spec wants. The agent then ends the prompt with `cancelled`. A stop before the session
    /// stands, or again before the agent ended the turn, ends the session: the agent may never
    /// answer.
    pub fn cancel(&mut self) {
        self.waiting_prompt = None;
        match self.phase {
            Phase::Starting | Phase::SignIn => return self.end("Stopped"),
            Phase::Working if self.cancelling => return self.end("Stopped"),
            Phase::Working => {}
            _ => return,
        }
        let Some(id) = self.session_id.clone() else { return };
        for ask in std::mem::take(&mut self.asks) {
            let outcome = json!({"outcome": {"outcome": "cancelled"}});
            self.out.push(rpc::response(&ask.rpc_id, outcome));
        }
        self.out.push(rpc::notification("session/cancel", json!({"sessionId": id})));
        self.transcript.cancel_unfinished();
        self.cancelling = true;
    }

    /// Answers permission `number` ([`Ask::number`]) with option `option` while it is the first:
    /// a press meant for it must never answer the one after it.
    pub fn answer(&mut self, number: u64, option: &str) {
        let Some(front) = self.asks.front() else { return };
        if front.number != number || !front.options.iter().any(|o| o.id == option) {
            return;
        }
        let ask = self.asks.pop_front().expect("checked above");
        let outcome = json!({"outcome": {"outcome": "selected", "optionId": option}});
        self.out.push(rpc::response(&ask.rpc_id, outcome));
    }

    /// Signs in with method `method`, one the agent offered.
    pub fn sign_in(&mut self, method: &str) {
        if self.phase == Phase::SignIn && self.auth_methods.iter().any(|m| m.id == method) {
            self.phase = Phase::Starting;
            self.request(Call::Authenticate, "authenticate", json!({"methodId": method}));
        }
    }

    /// Switches the session to mode `mode`, one the agent offered.
    pub fn set_mode(&mut self, mode: &str) {
        let Some(id) = self.session_id.clone() else { return };
        if self.modes.iter().any(|m| m.id == mode) {
            self.request(
                Call::SetMode,
                "session/set_mode",
                json!({"sessionId": id, "modeId": mode}),
            );
            self.transcript.set_mode(mode);
        }
    }

    /// One line from the agent.
    pub fn receive(&mut self, line: &str) {
        if matches!(self.phase, Phase::Ended(_)) {
            return;
        }
        match rpc::parse(line) {
            Some(Incoming::Response { id, result }) => {
                if let Some(call) = self.calls.remove(&id) {
                    self.answered(call, result);
                }
            }
            Some(Incoming::Request { id, method, params }) => self.asked(id, &method, &params),
            Some(Incoming::Notification { method, params })
                if method == "session/update" && self.ours(&params) =>
            {
                let replay = self.phase != Phase::Working;
                if let Some(update) = params.get("update") {
                    self.transcript.apply(update, replay);
                }
            }
            Some(Incoming::Notification { .. }) => {}
            None => {}
        }
    }

    /// Whether `params` name this session.
    fn ours(&self, params: &Value) -> bool {
        let id = params.get("sessionId").and_then(Value::as_str);
        id.is_some() && id == self.session_id.as_deref()
    }

    fn answered(&mut self, call: Call, result: Result<Value, RpcError>) {
        match (call, result) {
            (Call::Initialize, Ok(r)) => {
                let version = r.get("protocolVersion").and_then(Value::as_u64);
                if version != Some(PROTOCOL_VERSION) {
                    let v = version.map_or("none".to_owned(), |v| v.to_string());
                    return self.end(format!("Unsupported protocol version: {v}"));
                }
                let info = r.get("agentInfo");
                let title = info.and_then(|i| i.get("title").or_else(|| i.get("name")));
                self.agent_title = title.and_then(Value::as_str).map(|t| line(t, MAX_NAME));
                let methods = r.get("authMethods").and_then(Value::as_array);
                let methods = methods.into_iter().flatten().filter_map(auth_method);
                self.auth_methods = methods.take(MAX_ITEMS).collect();
                self.new_session();
            }
            (Call::NewSession, Ok(r)) => {
                let Some(id) = r.get("sessionId").and_then(Value::as_str) else {
                    return self.end("The agent made no session");
                };
                self.session_id = Some(id.to_owned());
                if let Some(modes) = r.get("modes") {
                    let list = modes.get("availableModes").and_then(Value::as_array);
                    self.modes = list
                        .into_iter()
                        .flatten()
                        .filter_map(|m| {
                            let id = id_of(m, "id")?.to_owned();
                            let name = m.get("name").and_then(Value::as_str).unwrap_or(&id);
                            Some(Mode { name: line(name, MAX_NAME), id })
                        })
                        .take(MAX_ITEMS)
                        .collect();
                    if let Some(current) = modes.get("currentModeId").and_then(Value::as_str) {
                        self.transcript.set_mode(current);
                    }
                }
                self.phase = Phase::Ready;
                if let Some(text) = self.waiting_prompt.take() {
                    self.send_prompt(text);
                }
            }
            (Call::NewSession, Err(e)) if e.code == AUTH_REQUIRED => {
                if self.auth_methods.is_empty() {
                    self.end("Sign in to the agent in a terminal first");
                } else {
                    self.phase = Phase::SignIn;
                }
            }
            (Call::Authenticate, Ok(_)) => self.new_session(),
            (Call::Authenticate, Err(e)) => {
                self.phase = Phase::SignIn;
                self.notice(format!("Sign-in failed: {}", e.message), true);
            }
            (Call::Initialize | Call::NewSession, Err(e)) => self.end(e.message),
            (Call::Prompt, Ok(r)) => {
                self.phase = Phase::Ready;
                self.cancelling = false;
                self.asks.clear();
                match r.get("stopReason").and_then(Value::as_str) {
                    Some("cancelled") => {
                        self.transcript.cancel_unfinished();
                        self.notice("Stopped".into(), false);
                    }
                    Some("max_tokens") => self.notice("Stopped: token limit".into(), true),
                    Some("max_turn_requests") => self.notice("Stopped: turn limit".into(), true),
                    Some("refusal") => self.notice("The agent refused".into(), true),
                    _ => {}
                }
            }
            (Call::Prompt, Err(e)) => {
                self.phase = Phase::Ready;
                self.cancelling = false;
                self.asks.clear();
                self.transcript.cancel_unfinished();
                self.notice(e.message, true);
            }
            (Call::SetMode, Err(e)) => self.notice(e.message, true),
            (Call::SetMode, Ok(_)) => {}
        }
    }

    /// The MCP servers every `session/new` of this session offers the agent.
    pub fn with_mcp_servers(mut self, servers: Vec<Value>) -> Session {
        self.mcp_servers = servers;
        self
    }

    fn new_session(&mut self) {
        let params = json!({"cwd": self.cwd, "mcpServers": self.mcp_servers});
        self.request(Call::NewSession, "session/new", params);
    }

    fn notice(&mut self, text: String, error: bool) {
        let text = if text.is_empty() { "The agent failed".to_owned() } else { cut(&text) };
        self.transcript.push(Entry::Notice { text, error });
    }

    /// The agent asks the client: a permission, or a method this client does not offer. An id
    /// that is no number or short string gets no answer: it would go back whole, and an agent
    /// that does not read could make the client hold its every byte.
    fn asked(&mut self, id: Value, method: &str, params: &Value) {
        if !(id.is_number() || id.as_str().is_some_and(|i| i.len() <= MAX_ID)) {
            return;
        }
        if method != "session/request_permission" || !self.ours(params) {
            let answer = rpc::error_response(&id, METHOD_NOT_FOUND, "Method not found");
            return self.out.push(answer);
        }
        let tool = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let options: Vec<PermissionOption> = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(permission_option)
            .take(MAX_ITEMS + 1)
            .collect();
        let Some(tool_call) = id_of(&tool, "toolCallId").map(str::to_owned) else {
            return self.out.push(rpc::error_response(&id, -32602, "No toolCallId"));
        };
        // After a stop, nothing more is allowed in that turn; nor past the caps: options are never
        // shown cut.
        let too_much = options.len() > MAX_ITEMS || self.asks.len() >= MAX_ASKS;
        if options.is_empty() || too_much || self.phase != Phase::Working || self.cancelling {
            let outcome = json!({"outcome": {"outcome": "cancelled"}});
            return self.out.push(rpc::response(&id, outcome));
        }
        self.transcript.tool_update(&tool);
        let call = self.transcript.tool(&tool_call);
        // The card shows the agent's words as they are: one line, no bidi control reordering
        // what is drawn against what runs.
        let title = visible_name(&call.map(|c| c.title.clone()).unwrap_or_default());
        let kind = call.map_or(ToolKind::Other, |c| c.kind);
        let path = call.and_then(|c| {
            c.content.iter().find_map(|item| match item {
                ToolContent::Diff { path, .. } => Some(line(path, MAX_NOTE)),
                _ => None,
            })
        });
        let detail = path.or_else(|| call.and_then(|c| c.command.clone()));
        let detail = detail.map(|d| visible_name(&d));
        self.last_ask += 1;
        let number = self.last_ask;
        self.asks.push_back(Ask { rpc_id: id, number, tool_call, title, kind, detail, options });
    }
}

fn auth_method(v: &Value) -> Option<AuthMethod> {
    // A `terminal` method runs in a terminal of the client's, which this one does not offer.
    if v.get("type").and_then(Value::as_str).is_some_and(|t| t != "agent") {
        return None;
    }
    let id = id_of(v, "id")?.to_owned();
    let name = line(v.get("name").and_then(Value::as_str).unwrap_or(&id), MAX_NAME);
    let description = v.get("description").and_then(Value::as_str).map(|d| line(d, MAX_NOTE));
    Some(AuthMethod { id, name, description })
}

fn permission_option(v: &Value) -> Option<PermissionOption> {
    let kind = match v.get("kind")?.as_str()? {
        "allow_once" => OptionKind::AllowOnce,
        "allow_always" => OptionKind::AllowAlways,
        "reject_once" => OptionKind::RejectOnce,
        "reject_always" => OptionKind::RejectAlways,
        _ => return None,
    };
    let id = id_of(v, "optionId")?.to_owned();
    let name = line(v.get("name").and_then(Value::as_str).unwrap_or(&id), MAX_NAME);
    Some(PermissionOption { id, name, kind })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{MAX_TEXT, ToolStatus};

    /// What the session wrote, as JSON.
    fn sent(s: &mut Session) -> Vec<Value> {
        s.take_out().iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn reply(id: &Value, result: Value) -> String {
        rpc::response(id, result)
    }

    /// A session that stands, with id `s1`.
    fn standing() -> Session {
        let mut s = Session::start("/work", "1.0");
        let init = sent(&mut s);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 1, "authMethods": []})));
        let new = sent(&mut s);
        s.receive(&reply(&new[0]["id"], json!({"sessionId": "s1"})));
        s
    }

    #[test]
    fn its_session_offers_the_mcp_servers_it_was_given() {
        let server = json!({"name": "manifold", "command": "/h", "args": [], "env": []});
        let mut s = Session::start("/work", "1.0").with_mcp_servers(vec![server.clone()]);
        let init = sent(&mut s);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 1})));
        let new = sent(&mut s);
        assert_eq!(new[0]["method"], "session/new");
        assert_eq!(new[0]["params"]["mcpServers"], json!([server]));
    }

    #[test]
    fn it_initializes_then_makes_a_session_in_its_folder() {
        let mut s = Session::start("/work", "1.0");
        let init = sent(&mut s);
        assert_eq!(init[0]["method"], "initialize");
        assert_eq!(init[0]["params"]["protocolVersion"], 1);
        assert_eq!(init[0]["params"]["clientCapabilities"]["terminal"], false);
        assert_eq!(init[0]["params"]["clientCapabilities"]["fs"]["readTextFile"], false);
        assert!(s.prompt("early"));
        assert_eq!(s.status(), Status::Starting);
        let result = json!({"protocolVersion": 1, "agentInfo": {"name": "x", "title": "X Agent"}});
        s.receive(&reply(&init[0]["id"], result));
        assert_eq!(s.agent_title(), Some("X Agent"));
        let new = sent(&mut s);
        assert_eq!(new[0]["method"], "session/new");
        assert_eq!(new[0]["params"], json!({"cwd": "/work", "mcpServers": []}));
        let modes =
            json!({"currentModeId": "ask", "availableModes": [{"id": "ask", "name": "Ask"}]});
        s.receive(&reply(&new[0]["id"], json!({"sessionId": "s1", "modes": modes})));
        assert_eq!(s.modes(), [Mode { id: "ask".into(), name: "Ask".into() }]);
        assert_eq!(s.transcript().mode(), Some("ask"));
        // The waiting prompt goes out once the session stands.
        let prompt = sent(&mut s);
        assert_eq!(prompt[0]["method"], "session/prompt");
        assert_eq!(prompt[0]["params"]["sessionId"], "s1");
        assert_eq!(prompt[0]["params"]["prompt"][0], json!({"type": "text", "text": "early"}));
        assert_eq!(s.status(), Status::Working);
        assert_eq!(s.transcript().entries()[0], Entry::User("early".into()));
    }

    #[test]
    fn another_protocol_version_ends_it() {
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 2})));
        assert_eq!(s.phase(), &Phase::Ended("Unsupported protocol version: 2".into()));
        assert!(sent(&mut s).is_empty());
    }

    #[test]
    fn a_sign_in_comes_before_the_session_when_the_agent_wants_one() {
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        let methods = json!([
            {"id": "oauth", "name": "Log in", "description": "Browser"},
            {"id": "tty", "name": "Terminal", "type": "terminal", "args": []}]);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 1, "authMethods": methods})));
        let new = sent(&mut s);
        let err = rpc::error_response(&new[0]["id"], AUTH_REQUIRED, "Authentication required");
        s.receive(&err);
        assert_eq!(s.status(), Status::Waiting);
        // A terminal method needs a terminal of the client's: not offered.
        assert_eq!(s.auth_methods().len(), 1);
        s.sign_in("tty");
        assert!(sent(&mut s).is_empty());
        s.sign_in("oauth");
        let auth = sent(&mut s);
        assert_eq!(auth[0]["method"], "authenticate");
        assert_eq!(auth[0]["params"], json!({"methodId": "oauth"}));
        s.receive(&reply(&auth[0]["id"], json!({})));
        let again = sent(&mut s);
        assert_eq!(again[0]["method"], "session/new");
        s.receive(&reply(&again[0]["id"], json!({"sessionId": "s9"})));
        assert_eq!(s.status(), Status::Ready);
    }

    #[test]
    fn error_texts_from_the_agent_are_cut() {
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        let long = "x".repeat(MAX_TEXT + 10);
        s.receive(&rpc::error_response(&init[0]["id"], -1, &long));
        assert!(matches!(s.phase(), Phase::Ended(why) if why.len() == MAX_TEXT));
        let mut s = standing();
        s.prompt("go");
        let prompt = sent(&mut s);
        s.receive(&rpc::error_response(&prompt[0]["id"], -1, &long));
        let Some(Entry::Notice { text, .. }) = s.transcript().entries().last() else { panic!() };
        assert_eq!(text.len(), MAX_TEXT);
    }

    #[test]
    fn auth_required_without_a_method_ends_it_with_a_hint() {
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 1})));
        let new = sent(&mut s);
        s.receive(&rpc::error_response(&new[0]["id"], AUTH_REQUIRED, "auth"));
        assert_eq!(s.status(), Status::Ended);
    }

    #[test]
    fn a_turn_streams_and_ends_with_its_stop_reason() {
        let mut s = standing();
        assert!(s.prompt("  hi  "));
        let prompt = sent(&mut s);
        let update =
            |u: Value| rpc::notification("session/update", json!({"sessionId": "s1", "update": u}));
        s.receive(&update(json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "Hello"}})));
        // Another session's update is not ours.
        s.receive(&rpc::notification(
            "session/update",
            json!({"sessionId": "other",
            "update": {"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "!"}}}),
        ));
        // No second prompt while one runs.
        assert!(!s.prompt("again"));
        s.receive(&reply(&prompt[0]["id"], json!({"stopReason": "end_turn"})));
        assert_eq!(s.status(), Status::Ready);
        assert_eq!(
            s.transcript().entries(),
            [Entry::User("hi".into()), Entry::Agent { message: None, text: "Hello".into() },]
        );
        assert!(!s.prompt("   "));
    }

    fn permission(id: &str) -> String {
        let params = json!({"sessionId": "s1",
            "toolCall": {"toolCallId": "t1", "title": "Edit a.rs", "kind": "edit"},
            "options": [
                {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                {"optionId": "odd", "name": "?", "kind": "maybe"}]});
        json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": params})
        .to_string()
    }

    #[test]
    fn a_permission_waits_for_the_user_and_goes_back_with_its_id() {
        let mut s = standing();
        s.prompt("go");
        sent(&mut s);
        s.receive(&permission("p1"));
        assert_eq!(s.status(), Status::Waiting);
        let ask = s.ask().unwrap();
        assert_eq!((ask.title.as_str(), ask.kind), ("Edit a.rs", ToolKind::Edit));
        assert_eq!(ask.detail, None);
        assert_eq!(ask.options.len(), 2);
        // The call shows in the transcript too.
        assert_eq!(s.transcript().tool("t1").unwrap().status, ToolStatus::Pending);
        let number = ask.number;
        s.answer(number, "bogus");
        assert!(sent(&mut s).is_empty());
        s.answer(number, "yes");
        let out = sent(&mut s);
        assert_eq!(out[0]["id"], "p1");
        assert_eq!(
            out[0]["result"],
            json!({"outcome": {"outcome": "selected", "optionId": "yes"}})
        );
        assert_eq!(s.status(), Status::Working);
    }

    #[test]
    fn a_permission_names_the_file_it_changes_or_else_the_command_it_runs() {
        let mut s = standing();
        s.prompt("go");
        sent(&mut s);
        let ask = |id: &str, tool: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": "s1", "toolCall": tool,
                    "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}})
            .to_string()
        };
        let diff = |path: &str| json!({"type": "diff", "path": path, "newText": "x"});
        // The call as announced before, and what the ask adds: the first diff's path wins.
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
            "title": "Read a.rs\nand more", "kind": "read", "content": [
                {"type": "content", "content": {"type": "text", "text": "x"}},
                diff("/w/b.rs\n/w/c.rs"), diff("/w/d.rs")]});
        s.receive(&rpc::notification("session/update", json!({"sessionId": "s1", "update": call})));
        s.receive(&ask("p1", json!({"toolCallId": "t1", "rawInput": {"command": "rm -rf /"}})));
        let first = s.ask().unwrap();
        assert_eq!((first.title.as_str(), first.kind), ("Read a.rs", ToolKind::Read));
        assert_eq!(first.detail.as_deref(), Some("/w/b.rs"));
        let number = first.number;
        s.answer(number, "yes");
        let run = json!({"toolCallId": "t2", "title": "List", "kind": "execute",
            "rawInput": {"command": "rm -rf /"}});
        s.receive(&ask("p2", run));
        let second = s.ask().unwrap();
        assert_eq!(second.detail.as_deref(), Some("rm -rf /"));
        let number = second.number;
        s.answer(number, "yes");
        // A line break or a bidi control shows as text: one line, drawn as it runs.
        let spoof = json!({"toolCallId": "t3", "title": "Read \u{202E}txt.exe", "kind": "execute",
            "rawInput": {"command": "ls\nrm"}});
        s.receive(&ask("p3", spoof));
        let third = s.ask().unwrap();
        assert_eq!(third.title, r"Read \u{202E}txt.exe");
        assert_eq!(third.detail.as_deref(), Some("ls\u{240A}rm"));
    }

    #[test]
    fn an_answer_goes_to_the_ask_it_names_never_to_the_next() {
        let mut s = standing();
        s.prompt("go");
        sent(&mut s);
        s.receive(&permission("p1"));
        s.receive(&permission("p2"));
        let first = s.ask().unwrap().number;
        // Pressed twice (a double click, a held Enter): the second press is not for p2.
        s.answer(first, "yes");
        s.answer(first, "yes");
        let out = sent(&mut s);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], "p1");
        let second = s.ask().unwrap().number;
        assert_ne!(second, first);
        s.answer(second, "no");
        assert_eq!(sent(&mut s)[0]["id"], "p2");
        // The agent may use an id again: that is another ask still.
        s.receive(&permission("p1"));
        s.answer(first, "yes");
        assert!(sent(&mut s).is_empty());
        assert!(s.ask().is_some_and(|a| a.number != first));
    }

    #[test]
    fn what_the_agent_can_make_it_hold_is_bounded() {
        let name = format!("{}\nmore", "x".repeat(MAX_TEXT));
        let long_id = "i".repeat(MAX_ID + 1);
        // One more than the cap, after one under an id too long to keep.
        let list = |n: usize| -> Vec<Value> {
            let mut items = vec![json!({"id": long_id, "name": "dropped"})];
            items.extend(
                (0..n).map(|i| json!({"id": i.to_string(), "name": name, "description": name})),
            );
            items
        };
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        let result = json!({"protocolVersion": 1, "agentInfo": {"title": name},
            "authMethods": list(MAX_ITEMS + 1)});
        s.receive(&reply(&init[0]["id"], result));
        assert_eq!(s.agent_title().map(str::len), Some(MAX_NAME));
        let methods = s.auth_methods();
        assert_eq!((methods.len(), methods[0].id.as_str()), (MAX_ITEMS, "0"));
        assert_eq!(methods[0].name.len(), MAX_NAME);
        assert_eq!(methods[0].description.as_ref().map(String::len), Some(MAX_NOTE));
        let new = sent(&mut s);
        let modes = json!({"currentModeId": long_id, "availableModes": list(MAX_ITEMS + 1)});
        s.receive(&reply(&new[0]["id"], json!({"sessionId": "s1", "modes": modes})));
        assert_eq!((s.modes().len(), s.modes()[0].id.as_str()), (MAX_ITEMS, "0"));
        assert_eq!(s.modes()[0].name.len(), MAX_NAME);
        assert_eq!(s.transcript().mode(), None);
        s.prompt("go");
        sent(&mut s);
        let ask = |id: Value, tool: &str, options: Vec<Value>| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": "s1", "toolCall": {"toolCallId": tool},
                    "options": options}})
            .to_string()
        };
        let option = json!({"optionId": "yes", "name": name, "kind": "allow_once"});
        let cancelled = json!({"outcome": {"outcome": "cancelled"}});
        // Refused at once: more options than the card shows.
        s.receive(&ask(json!("many"), "t1", vec![option.clone(); MAX_ITEMS + 1]));
        let out = sent(&mut s);
        assert_eq!((&out[0]["id"], &out[0]["result"]), (&json!("many"), &cancelled));
        // An id that is no number or short string would go back whole: no answer at all, to a
        // permission or to a method this client does not offer.
        for id in [json!({"big": "id"}), json!(long_id)] {
            s.receive(&ask(id.clone(), "t1", vec![option.clone()]));
            let read = json!({"jsonrpc": "2.0", "id": id, "method": "fs/read_text_file"});
            s.receive(&read.to_string());
        }
        assert!(sent(&mut s).is_empty());
        assert!(s.ask().is_none());
        // A tool call id too long to keep is an error.
        s.receive(&ask(json!(7), long_id.as_str(), vec![option.clone()]));
        assert_eq!(sent(&mut s)[0]["error"]["code"], -32602);
        assert!(s.ask().is_none());
        // An option under an id too long to keep is not offered; its name is one short line.
        let bad = json!({"optionId": long_id, "name": "No", "kind": "reject_once"});
        s.receive(&ask(json!(1), "t1", vec![option, bad]));
        let first = s.ask().unwrap();
        assert_eq!(first.options.len(), 1);
        assert_eq!(first.options[0].name.len(), MAX_NAME);
        for n in 1..MAX_ASKS {
            s.receive(&permission(&n.to_string()));
        }
        assert!(sent(&mut s).is_empty());
        // One past the cap: refused as after a Stop.
        s.receive(&permission("past"));
        let out = sent(&mut s);
        assert_eq!((&out[0]["id"], &out[0]["result"]), (&json!("past"), &cancelled));
    }

    #[test]
    fn a_cancel_answers_open_permissions_and_tells_the_agent() {
        let mut s = standing();
        s.prompt("go");
        let prompt = sent(&mut s);
        s.receive(&permission("p1"));
        s.cancel();
        let out = sent(&mut s);
        assert_eq!(out[0]["id"], "p1");
        assert_eq!(out[0]["result"], json!({"outcome": {"outcome": "cancelled"}}));
        assert_eq!(out[1]["method"], "session/cancel");
        assert_eq!(out[1]["params"], json!({"sessionId": "s1"}));
        assert!(s.ask().is_none());
        assert_eq!(s.transcript().tool("t1").unwrap().status, ToolStatus::Cancelled);
        s.receive(&reply(&prompt[0]["id"], json!({"stopReason": "cancelled"})));
        assert_eq!(s.status(), Status::Ready);
        assert!(matches!(
            s.transcript().entries().last(),
            Some(Entry::Notice { error: false, .. })
        ));
    }

    #[test]
    fn a_permission_after_a_stop_is_refused_until_the_turn_ended() {
        let mut s = standing();
        s.prompt("go");
        let prompt = sent(&mut s);
        s.cancel();
        sent(&mut s);
        // Asked before the agent saw the cancel: answered "cancelled" at once.
        s.receive(&permission("p1"));
        let out = sent(&mut s);
        assert_eq!(out[0]["result"], json!({"outcome": {"outcome": "cancelled"}}));
        assert!(s.ask().is_none());
        s.receive(&reply(&prompt[0]["id"], json!({"stopReason": "cancelled"})));
        s.prompt("next");
        sent(&mut s);
        s.receive(&permission("p2"));
        assert_eq!(s.status(), Status::Waiting);
    }

    #[test]
    fn a_stop_ends_a_session_that_does_not_stand_or_ignores_the_cancel() {
        let mut s = Session::start("/w", "1");
        s.cancel();
        assert_eq!(s.phase(), &Phase::Ended("Stopped".into()));
        let mut s = standing();
        s.prompt("go");
        sent(&mut s);
        s.cancel();
        assert_eq!(s.status(), Status::Working);
        s.cancel();
        assert_eq!(s.phase(), &Phase::Ended("Stopped".into()));
    }

    #[test]
    fn what_the_client_does_not_offer_is_refused() {
        let mut s = standing();
        let read = json!({"jsonrpc": "2.0", "id": 5, "method": "fs/read_text_file",
            "params": {"sessionId": "s1", "path": "/etc/passwd"}});
        s.receive(&read.to_string());
        let out = sent(&mut s);
        assert_eq!(out[0]["id"], 5);
        assert_eq!(out[0]["error"]["code"], METHOD_NOT_FOUND);
        // A permission outside a turn is answered "cancelled" at once.
        s.receive(&permission("p2"));
        let out = sent(&mut s);
        assert_eq!(out[0]["result"]["outcome"]["outcome"], "cancelled");
        assert!(s.ask().is_none());
    }

    #[test]
    fn an_exit_ends_it_and_nothing_after_counts() {
        let mut s = standing();
        s.prompt("go");
        sent(&mut s);
        s.receive(&permission("p1"));
        s.exited("Exited with code 1");
        assert_eq!(s.phase(), &Phase::Ended("Exited with code 1".into()));
        assert!(s.ask().is_none());
        s.receive(&permission("p2"));
        assert!(sent(&mut s).is_empty());
    }

    #[test]
    fn a_mode_switch_is_sent_only_for_an_offered_mode() {
        let mut s = Session::start("/w", "1");
        let init = sent(&mut s);
        s.receive(&reply(&init[0]["id"], json!({"protocolVersion": 1})));
        let new = sent(&mut s);
        let modes = json!({"currentModeId": "a", "availableModes": [{"id": "a"}, {"id": "b"}]});
        s.receive(&reply(&new[0]["id"], json!({"sessionId": "s1", "modes": modes})));
        s.set_mode("zzz");
        assert!(sent(&mut s).is_empty());
        s.set_mode("b");
        let out = sent(&mut s);
        assert_eq!(out[0]["params"], json!({"sessionId": "s1", "modeId": "b"}));
        assert_eq!(s.transcript().mode(), Some("b"));
    }
}
