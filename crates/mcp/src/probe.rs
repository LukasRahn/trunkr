//! The Library's test of a server at an address: asked as an agent would ask it, with its keys,
//! and what came of it for its row (`trunkr_core::mcp_probe` has the questions and the words).

use std::time::Duration;

use serde_json::{Value, json};
use trunkr_core::mcp_library::is_sse;
use trunkr_core::mcp_probe::{
    Heard, INITIALIZED, Verdict, address_verdict, hear, initialize, one_line, tools_list,
};

use crate::http::{Address, Answer, Body, Client, Fault, Head, Mirrors, Wait};

/// The version whose messages stand alone, without a session.
const ALONE: &str = "2026-07-28";

/// Asks the server at `address` for its tools; `wait` is how long it has for each answer.
pub fn test(address: &Address, wait: Duration) -> Verdict {
    let client = Client::new(&address.url);
    let asks = Asks { client: &client, address, wait };
    if is_sse(&address.url) {
        // The older way: a stream is all there is to ask for.
        let wait = Wait { quiet: Some(wait), ..Wait::default() };
        return match client.listen(address, &Head::default(), None, wait) {
            Ok(_) => Verdict::Answers,
            Err(fault) => asks.failed(&fault),
        };
    }
    let (session, answer) = match asks.ask(&Head::default(), &initialize()) {
        Ok(answer) => answer,
        // One that has no sessions any more refuses to open one.
        Err(fault @ Fault::Refused { .. }) => {
            return asks.alone().unwrap_or_else(|| asks.failed(&fault));
        }
        Err(fault) => return asks.failed(&fault),
    };
    match answer.as_deref().map(hear) {
        Some(Heard::Ready) => {}
        Some(Heard::Refused(why)) => {
            return asks.alone().unwrap_or_else(|| Verdict::Failed(format!("It refused: {why}")));
        }
        _ => return Verdict::Failed("Answers, but not as an MCP server".into()),
    }
    let version = answer.and_then(|line| {
        let answer = serde_json::from_str::<Value>(&line).ok()?;
        Some(answer.get("result")?.get("protocolVersion")?.as_str()?.to_owned())
    });
    let head = Head { session, version, mirrored: Vec::new() };
    let listed = asks.ask(&head, INITIALIZED).and_then(|_| asks.ask(&head, &tools_list()));
    if head.session.is_some() {
        client.end(address, &head, wait);
    }
    match listed {
        Ok((_, answer)) => listed_tools(answer),
        Err(fault) => asks.failed(&fault),
    }
}

fn listed_tools(answer: Option<String>) -> Verdict {
    match answer.as_deref().map(hear) {
        Some(Heard::Tools(tools)) => Verdict::Works(tools),
        Some(Heard::Refused(why)) => Verdict::Failed(format!("It refused: {why}")),
        _ => Verdict::Failed("Started, but listed no tools".into()),
    }
}

struct Asks<'a> {
    client: &'a Client,
    address: &'a Address,
    wait: Duration,
}

impl Asks<'_> {
    /// The session a message opened, and the server's answer to it, `None` where it gave none.
    fn ask(&self, head: &Head, message: &str) -> Result<(Option<String>, Option<String>), Fault> {
        let Answer { session, body } =
            self.client.post(self.address, head, message, Some(self.wait))?;
        let mut said: Box<dyn Iterator<Item = String>> = match body {
            Body::Nothing => return Ok((session, None)),
            Body::Json(text) => Box::new(std::iter::once(text)),
            Body::Events(events) => Box::new(events),
        };
        // What else it says before its answer is nothing to a test.
        Ok((session, said.find(|text| hear(text) != Heard::Other)))
    }

    /// `tools/list` as a message of its own; `None`: it does not speak that way either.
    fn alone(&self) -> Option<Verdict> {
        let mut message: Value = serde_json::from_str(&tools_list()).ok()?;
        message["params"] = json!({"_meta": {
            "io.modelcontextprotocol/protocolVersion": ALONE,
            "io.modelcontextprotocol/clientInfo": {"name": "trunkr", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {}
        }});
        let head = Head::of(&message, &Mirrors::new())?;
        let answer = self.ask(&head, &message.to_string()).ok()?.1?;
        match hear(&answer) {
            Heard::Tools(tools) => Some(Verdict::Works(tools)),
            _ => None,
        }
    }

    fn failed(&self, fault: &Fault) -> Verdict {
        let keyed = !self.address.headers.is_empty();
        match fault {
            Fault::Unreached(_) => address_verdict(0),
            Fault::Unauthorized { .. } if keyed => Verdict::Refused(None),
            Fault::Refused { status: 403, body } if keyed => {
                Verdict::Refused(Some(forbidden(body)))
            }
            Fault::Unauthorized { .. } => Verdict::SignIn,
            Fault::Refused { status, .. } => address_verdict(*status),
            Fault::NoSession | Fault::Broken(_) | Fault::Said(_) => {
                Verdict::Failed(one_line(&fault.line()))
            }
        }
    }
}

/// Why a server that knows the key says no, for its row: its own words, where it has some.
fn forbidden(body: &str) -> String {
    let said = serde_json::from_str::<Value>(body).unwrap_or_default();
    let ways = ["/error/message", "/error_description", "/message", "/detail"];
    let why = ways.iter().find_map(|way| said.pointer(way)?.as_str()).map(one_line);
    match why.filter(|why| !why.is_empty()) {
        Some(why) => format!("It refused: {why}"),
        None => "Refused (HTTP 403)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Asked, Reply, Server};

    const WAIT: Duration = Duration::from_secs(20);

    fn at(url: String, key: Option<&str>) -> Address {
        let headers = key.map(|key| ("Authorization".to_owned(), key.to_owned()));
        Address { url, headers: headers.into_iter().collect(), until: None }
    }

    fn tested(key: Option<&str>, answer: fn(&Asked, &mut Reply)) -> (Verdict, Vec<Asked>) {
        let server = Server::start(answer);
        (test(&at(server.url(), key), WAIT), server.asked())
    }

    const TOOLS: &str = r#"{"tools":[{"name":"find"},{"name":"read"}]}"#;

    /// The row of an address says how many tools it has, as a program's does.
    #[test]
    fn an_address_lists_its_tools_in_a_session_it_ends() {
        let (verdict, asked) = tested(Some("Bearer k"), |asked, reply| match &*asked.says() {
            _ if asked.header("authorization") != Some("Bearer k") => reply.status(401),
            "initialize" => {
                let version = r#"{"protocolVersion":"2025-03-26"}"#;
                reply.result("mcp-session-id: s1\r\n", &asked.id(), version);
            }
            _ if asked.header("mcp-session-id") != Some("s1") => reply.status(400),
            "tools/list" => {
                reply.stream();
                reply.event(r#"data: {"jsonrpc":"2.0","method":"notifications/message"}"#);
                let id = asked.id();
                reply.event(&format!(r#"data: {{"jsonrpc":"2.0","id":{id},"result":{TOOLS}}}"#));
                reply.end();
            }
            _ => reply.status(202),
        });
        let Verdict::Works(tools) = verdict else { panic!("{verdict:?}") };
        assert_eq!(tools.names, ["find", "read"]);
        let last = asked.last().unwrap();
        assert_eq!((&*last.method, last.header("mcp-session-id")), ("DELETE", Some("s1")));
        assert_eq!(last.header("mcp-protocol-version"), Some("2025-03-26"));
    }

    #[test]
    fn a_server_without_sessions_lists_them_too() {
        let (verdict, _) = tested(None, |asked, reply| match asked.header("mcp-method") {
            Some("tools/list") if asked.header("mcp-protocol-version") == Some(ALONE) => {
                reply.result("", &asked.id(), TOOLS);
            }
            _ => reply.status(400),
        });
        assert_eq!(verdict.line(), "Works \u{b7} 2 tools");
    }

    #[test]
    fn what_is_no_server_or_wants_a_sign_in_says_so() {
        let said = |key, answer| tested(key, answer).0;
        assert_eq!(said(None, |_, reply| reply.status(401)), Verdict::SignIn);
        assert_eq!(said(Some("k"), |_, r| r.status(401)).line(), "Refuses the stored key");
        let no = said(Some("k"), |_, r| r.status(403));
        assert_eq!(no, Verdict::Refused(Some("Refused (HTTP 403)".into())));
        assert_eq!(no.line(), "Refuses the stored key");
        let why = said(Some("k"), |_, r| {
            r.whole(403, "application/json", "", r#"{"message": "Not for\nthis app"}"#);
        });
        assert_eq!(why, Verdict::Refused(Some("It refused: Not for this app".into())));
        assert_eq!(said(None, |_, r| r.status(404)).line(), "Answers with an error (HTTP 404)");
        let page = said(None, |_, r| r.whole(200, "text/html", "", "<html>"));
        assert_eq!(page.line(), "Answers, but not as an MCP server");
        let gone = {
            let server = Server::start(|_, _| {});
            server.url()
        };
        assert_eq!(test(&at(gone, None), WAIT).line(), "No answer");
    }

    /// A key goes to the place it was stored for, and to no other.
    #[test]
    fn a_redirect_is_followed_at_the_same_place_alone() {
        let (verdict, _) = tested(Some("k"), |asked, reply| match (&*asked.path, &*asked.says()) {
            ("/mcp", _) => reply.whole(307, "text/plain", "location: /moved\r\n", ""),
            (_, "initialize") => reply.result("", &asked.id(), "{}"),
            (_, "tools/list") => reply.result("", &asked.id(), TOOLS),
            _ => reply.status(202),
        });
        assert!(matches!(verdict, Verdict::Works(_)), "{verdict:?}");
        let other = Server::start(|_, reply| reply.status(200));
        let to = other.url();
        let server = Server::start(move |_, reply| {
            reply.whole(307, "text/plain", &format!("location: {to}\r\n"), "");
        });
        let verdict = test(&at(server.url(), Some("k")), WAIT);
        assert!(verdict.line().contains("has moved to 127.0.0.1"), "{verdict:?}");
        assert!(other.asked().is_empty(), "the key went to another place");
    }
}
