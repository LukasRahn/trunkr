//! A scripted ACP agent, for a debug build's "Demo agent" and the tests: it speaks the protocol
//! as a real agent does (initialize, a session with two modes, a turn with a thought, a plan,
//! tool calls, a permission and a streamed answer) but touches nothing and needs no account.
//! The app runs it on threads of its own ([`crate::process::demo`]).

use std::io::{Read, Write};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::process::read_lines;
use crate::rpc::{self, Incoming, METHOD_NOT_FOUND};

/// Runs the agent on `input` and `output` until `input` ends; `step` is the pause between the
/// steps of a turn (none in a test).
pub fn run(input: impl Read + Send + 'static, output: impl Write, step: Duration) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || read_lines(input, |line| tx.send(line).is_ok()));
    let mut agent = Demo { out: output, rx, step, sessions: 0, asks: 0, turns: 0 };
    while let Ok(line) = agent.rx.recv() {
        agent.handle(&line);
    }
}

struct Demo<W> {
    out: W,
    rx: mpsc::Receiver<String>,
    step: Duration,
    sessions: u32,
    asks: u32,
    turns: u32,
}

/// How a pause in a turn ended.
enum Pause {
    Over,
    Cancelled,
    /// The client is gone.
    Closed,
}

impl<W: Write> Demo<W> {
    fn send(&mut self, line: String) {
        let _ = writeln!(self.out, "{line}");
        let _ = self.out.flush();
    }

    fn update(&mut self, session: &str, update: Value) {
        let params = json!({"sessionId": session, "update": update});
        self.send(rpc::notification("session/update", params));
    }

    fn handle(&mut self, line: &str) {
        let Some(Incoming::Request { id, method, params }) = rpc::parse(line) else { return };
        match method.as_str() {
            "initialize" => self.send(rpc::response(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {"loadSession": false, "promptCapabilities": {}},
                    "agentInfo": {"name": "demo", "title": "Demo agent", "version": "1"},
                    "authMethods": [],
                }),
            )),
            "session/new" => {
                self.sessions += 1;
                let session = format!("demo-{}", self.sessions);
                self.send(rpc::response(
                    &id,
                    json!({
                        "sessionId": session,
                        "modes": {"currentModeId": "default", "availableModes": [
                            {"id": "default", "name": "Default"},
                            {"id": "plan", "name": "Plan"}]},
                    }),
                ));
                self.update(
                    &session,
                    json!({"sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {"name": "review", "description": "Review the changes"},
                        {"name": "test", "description": "Run the tests"}]}),
                );
            }
            "session/set_mode" => {
                let session = str_of(&params, "sessionId");
                let mode = str_of(&params, "modeId");
                self.send(rpc::response(&id, json!({})));
                self.update(
                    &session,
                    json!({"sessionUpdate": "current_mode_update",
                    "currentModeId": mode}),
                );
            }
            "session/prompt" => {
                let session = str_of(&params, "sessionId");
                let text = params["prompt"][0]["text"].as_str().unwrap_or_default().to_owned();
                let stop = self.turn(&session, &text);
                if let Some(stop) = stop {
                    self.send(rpc::response(&id, json!({"stopReason": stop})));
                }
            }
            _ => self.send(rpc::error_response(&id, METHOD_NOT_FOUND, "Method not found")),
        }
    }

    /// Waits `step`, taking what the client says meanwhile.
    fn pause(&mut self) -> Pause {
        let until = Instant::now() + self.step;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(line) => {
                    if is_cancel(&line) {
                        return Pause::Cancelled;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return Pause::Over,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Pause::Closed,
            }
        }
    }

    /// Asks for a permission and waits for the answer: the option picked, `None` for cancelled.
    fn ask(&mut self, session: &str, tool: &str, title: &str) -> Result<Option<String>, ()> {
        self.asks += 1;
        let id = json!(format!("perm-{}", self.asks));
        let params = json!({"sessionId": session,
            "toolCall": {"toolCallId": tool, "title": title, "kind": "edit"},
            "options": [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]});
        self.send(
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": params})
            .to_string(),
        );
        loop {
            let line = self.rx.recv().map_err(|_| ())?;
            if let Some(Incoming::Request { id: other, .. }) = rpc::parse(&line) {
                self.send(rpc::error_response(&other, METHOD_NOT_FOUND, "Busy"));
                continue;
            }
            let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(&line) else { continue };
            if msg.get("id") == Some(&id) {
                let outcome = &msg["result"]["outcome"];
                return Ok(match outcome["outcome"].as_str() {
                    Some("selected") => outcome["optionId"].as_str().map(str::to_owned),
                    _ => None,
                });
            }
        }
    }

    /// One turn; the stop reason, or `None` when the client is gone.
    fn turn(&mut self, session: &str, text: &str) -> Option<&'static str> {
        macro_rules! pause {
            () => {
                match self.pause() {
                    Pause::Over => {}
                    Pause::Cancelled => return Some("cancelled"),
                    Pause::Closed => return None,
                }
            };
        }
        let plan = |a: &str, b: &str, c: &str| {
            json!({"sessionUpdate": "plan", "entries": [
                {"content": "Read the code", "priority": "high", "status": a},
                {"content": "Change the greeting", "priority": "medium", "status": b},
                {"content": "Run the tests", "priority": "low", "status": c}]})
        };
        self.turns += 1;
        let n = self.turns;
        let (read, edit, test) = (format!("read-{n}"), format!("edit-{n}"), format!("run-{n}"));
        let thought = format!("The user asks: \"{}\". I'll look at the code first.", short(text));
        self.update(session, chunk("agent_thought_chunk", &thought));
        pause!();
        self.update(session, plan("in_progress", "pending", "pending"));
        self.update(
            session,
            json!({"sessionUpdate": "tool_call", "toolCallId": read,
            "title": "Read src/greeting.rs", "kind": "read", "status": "in_progress",
            "locations": [{"path": "/demo/src/greeting.rs", "line": 1}]}),
        );
        pause!();
        self.update(
            session,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": read,
            "status": "completed", "content": [{"type": "content", "content": {"type": "text",
                "text": "pub fn greeting() -> &'static str {\n    \"Hello\"\n}"}}]}),
        );
        self.update(session, plan("completed", "in_progress", "pending"));
        self.update(
            session,
            json!({"sessionUpdate": "tool_call", "toolCallId": edit,
            "title": "Edit src/greeting.rs", "kind": "edit", "status": "pending",
            "content": [{"type": "diff", "path": "/demo/src/greeting.rs",
                "oldText": "pub fn greeting() -> &'static str {\n    \"Hello\"\n}",
                "newText": "pub fn greeting() -> &'static str {\n    \"Hello, world\"\n}"}]}),
        );
        let allowed = match self.ask(session, &edit, "Edit src/greeting.rs") {
            Err(()) => return None,
            Ok(None) => return Some("cancelled"),
            Ok(Some(option)) => option != "reject",
        };
        let status = if allowed { "completed" } else { "failed" };
        self.update(
            session,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": edit,
            "status": status}),
        );
        pause!();
        self.update(session, plan("completed", "completed", "in_progress"));
        self.update(
            session,
            json!({"sessionUpdate": "tool_call", "toolCallId": test,
            "title": "cargo test", "kind": "execute", "status": "in_progress"}),
        );
        pause!();
        self.update(
            session,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": test,
            "status": "completed", "content": [{"type": "content", "content": {"type": "text",
                "text": "running 3 tests\ntest result: ok. 3 passed; 0 failed"}}]}),
        );
        self.update(session, plan("completed", "completed", "completed"));
        let answer = if allowed {
            "Done. I changed the greeting in `src/greeting.rs` to \"Hello, world\" and ran the \
             tests: all 3 pass."
        } else {
            "Understood, I left `src/greeting.rs` as it was. The tests still pass."
        };
        for word in answer.split_inclusive(' ') {
            self.update(session, chunk("agent_message_chunk", word));
            if !self.step.is_zero() {
                thread::sleep(self.step / 8);
            }
        }
        self.update(
            session,
            json!({"sessionUpdate": "usage_update", "used": 18_400,
            "size": 200_000}),
        );
        Some("end_turn")
    }
}

fn chunk(kind: &str, text: &str) -> Value {
    json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}})
}

fn str_of(params: &Value, key: &str) -> String {
    params.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn is_cancel(line: &str) -> bool {
    let parsed = rpc::parse(line);
    matches!(parsed, Some(Incoming::Notification { method, .. }) if method == "session/cancel")
}

/// At most 60 characters of `text`, on one line.
fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut s: String = line.chars().take(60).collect();
    if s.len() < line.len() {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Session, Status};
    use crate::transcript::{Entry, ToolStatus};
    use std::io::{BufRead, BufReader, PipeReader, PipeWriter};

    /// A session against the demo, over OS pipes, as the app runs it (without the process).
    struct Wire {
        session: Session,
        to_agent: PipeWriter,
        from_agent: mpsc::Receiver<String>,
    }

    impl Wire {
        fn new() -> Wire {
            let (agent_in, to_agent) = std::io::pipe().unwrap();
            let (from_agent_r, agent_out) = std::io::pipe().unwrap();
            thread::spawn(move || run(agent_in, agent_out, Duration::ZERO));
            let (tx, from_agent) = mpsc::channel();
            thread::spawn(move || {
                let reader: BufReader<PipeReader> = BufReader::new(from_agent_r);
                for line in reader.lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            });
            let mut wire = Wire { session: Session::start("/demo", "test"), to_agent, from_agent };
            wire.flush();
            wire
        }

        fn flush(&mut self) {
            for line in self.session.take_out() {
                writeln!(self.to_agent, "{line}").unwrap();
            }
        }

        /// Feeds the agent's lines to the session until `done` says so; panics after 10 s.
        fn until(&mut self, done: impl Fn(&Session) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(&self.session) {
                let left = deadline.saturating_duration_since(Instant::now());
                let line = self.from_agent.recv_timeout(left).expect("the demo agent answers");
                self.session.receive(&line);
                self.flush();
            }
        }
    }

    #[test]
    fn a_whole_turn_against_the_demo_agent() {
        let mut w = Wire::new();
        w.until(|s| s.status() == Status::Ready);
        assert_eq!(w.session.agent_title(), Some("Demo agent"));
        assert_eq!(w.session.modes().len(), 2);
        assert!(w.session.prompt("Make the greeting friendlier"));
        w.flush();
        w.until(|s| s.ask().is_some());
        assert_eq!(w.session.status(), Status::Waiting);
        let ask = w.session.ask().unwrap().number;
        w.session.answer(ask, "allow");
        w.flush();
        w.until(|s| s.status() == Status::Ready);
        let t = w.session.transcript();
        assert_eq!(t.tool("edit-1").unwrap().status, ToolStatus::Completed);
        assert_eq!(t.tool("run-1").unwrap().status, ToolStatus::Completed);
        assert!(t.plan().iter().all(|p| p.status == crate::transcript::PlanStatus::Completed));
        let Some(Entry::Agent { text, .. }) = t.entries().last() else { panic!("no answer") };
        assert!(text.starts_with("Done."), "{text}");
        assert_eq!(t.usage(), Some((18_400, 200_000)));
    }

    #[test]
    fn a_cancel_while_the_demo_asks_stops_the_turn() {
        let mut w = Wire::new();
        w.until(|s| s.status() == Status::Ready);
        w.session.prompt("go");
        w.flush();
        w.until(|s| s.ask().is_some());
        w.session.cancel();
        w.flush();
        w.until(|s| s.status() == Status::Ready);
        assert_eq!(w.session.transcript().tool("edit-1").unwrap().status, ToolStatus::Cancelled);
        // The next turn runs as the first did.
        w.session.prompt("again");
        w.flush();
        w.until(|s| s.ask().is_some());
        let ask = w.session.ask().unwrap().number;
        w.session.answer(ask, "reject");
        w.flush();
        w.until(|s| s.status() == Status::Ready);
        let t = w.session.transcript();
        assert_eq!(t.tool("edit-2").unwrap().status, ToolStatus::Failed);
        let Some(Entry::Agent { text, .. }) = t.entries().last() else { panic!() };
        assert!(text.starts_with("Understood"), "{text}");
    }
}
