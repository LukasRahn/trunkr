//! The MCP library's test of an installed server (#631): what the app says to a server it
//! started, and what the server's lines mean. UI-free and without a process: the app starts the
//! program as the helper would (`mcp_library::spawn_reply`'s command and keys), writes
//! [`initialize`], waits for [`Heard::Ready`], writes [`INITIALIZED`] and [`tools_list`], and
//! ends it at [`Heard::Tools`]. A server at an address is asked once whether it answers
//! ([`address_verdict`]): signing in is the agent's own, so its tools are not listed here.

use serde_json::{Value, json};

/// How long a server may take to answer both questions. A runner's first start fetches its
/// package, which takes its time.
pub const PROBE_SECS: u64 = 90;

/// The id of the `initialize` request, and of the `tools/list` after it.
const INIT_ID: u64 = 1;
const TOOLS_ID: u64 = 2;

/// The first line the app writes.
pub fn initialize() -> String {
    json!({
        "jsonrpc": "2.0",
        "id": INIT_ID,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "manifold", "version": "1"}
        }
    })
    .to_string()
}

/// Written once the server answered [`initialize`].
pub const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

/// Written after [`INITIALIZED`].
pub fn tools_list() -> String {
    json!({"jsonrpc": "2.0", "id": TOOLS_ID, "method": "tools/list"}).to_string()
}

/// What one line of the server means to the test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// It answered `initialize`.
    Ready,
    /// It listed its tools: how many, and whether it has more pages of them.
    Tools { count: usize, more: bool },
    /// It refused one of the two, in its own words.
    Refused(String),
    /// Anything else: a log line, a notification, a question of its own.
    Other,
}

/// What `line` of a server's stdout means.
pub fn hear(line: &str) -> Heard {
    let Ok(msg) = serde_json::from_str::<Value>(line) else { return Heard::Other };
    let id = msg.get("id").and_then(Value::as_u64);
    // A request of the server's own carries a method: not an answer, whatever its id.
    if msg.get("method").is_some() || !matches!(id, Some(INIT_ID | TOOLS_ID)) {
        return Heard::Other;
    }
    if let Some(error) = msg.get("error") {
        let said = error.get("message").and_then(Value::as_str).unwrap_or("it gave no reason");
        return Heard::Refused(one_line(said));
    }
    let Some(result) = msg.get("result") else { return Heard::Other };
    if id == Some(INIT_ID) {
        return Heard::Ready;
    }
    let tools = result.get("tools").and_then(Value::as_array);
    let more = result.get("nextCursor").is_some_and(|c| c.as_str().is_some_and(|c| !c.is_empty()));
    Heard::Tools { count: tools.map_or(0, Vec::len), more }
}

/// A reason on one line, short enough for a row: a server's own words may be anything.
pub fn one_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    match line.char_indices().nth(120) {
        Some((at, _)) => format!("{}\u{2026}", &line[..at]),
        None => line,
    }
}

/// What a test came to, for the server's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A program that started and listed its tools.
    Works { tools: usize, more: bool },
    /// An address that answers.
    Answers,
    /// An address that answers and wants a sign-in, which the agent does.
    SignIn,
    /// It did not: why.
    Failed(String),
}

impl Verdict {
    pub fn ok(&self) -> bool {
        !matches!(self, Verdict::Failed(_))
    }

    /// The row's line.
    pub fn line(&self) -> String {
        match self {
            Verdict::Works { tools: 1, more: false } => "Works \u{b7} 1 tool".into(),
            Verdict::Works { tools, more: false } => format!("Works \u{b7} {tools} tools"),
            Verdict::Works { tools, more: true } => format!("Works \u{b7} {tools}+ tools"),
            Verdict::Answers => "Answers".into(),
            Verdict::SignIn => "Answers \u{b7} your agent signs in".into(),
            Verdict::Failed(why) => why.clone(),
        }
    }
}

/// Why a program's test ended without its tools: `said` is the last the app heard of it (its
/// exit and last word on stderr), `ready` whether it had answered `initialize`.
pub fn ended(said: &str, ready: bool) -> Verdict {
    let said = one_line(said);
    let what = if ready { "Started, then ended" } else { "Did not start" };
    Verdict::Failed(if said.is_empty() { what.to_owned() } else { format!("{what}: {said}") })
}

/// The test ran out of time ([`PROBE_SECS`]).
pub fn timed_out(ready: bool) -> Verdict {
    Verdict::Failed(match ready {
        true => "Started, but listed no tools in time".into(),
        false => "No answer in time".into(),
    })
}

/// What an address's answer to one `initialize` means: `status` is its HTTP status, 0 for no
/// answer at all.
pub fn address_verdict(status: u16) -> Verdict {
    match status {
        0 => Verdict::Failed("No answer".into()),
        401 | 403 => Verdict::SignIn,
        // It is there and speaks HTTP; what it thinks of a request without a session is its own.
        200..=299 | 400 | 405 | 406 => Verdict::Answers,
        other => Verdict::Failed(format!("Answers with an error (HTTP {other})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_questions_are_json_rpc_requests() {
        let init: Value = serde_json::from_str(&initialize()).unwrap();
        assert_eq!((init["id"].as_u64(), init["method"].as_str()), (Some(1), Some("initialize")));
        assert_eq!(init["params"]["clientInfo"]["name"], "manifold");
        let list: Value = serde_json::from_str(&tools_list()).unwrap();
        assert_eq!((list["id"].as_u64(), list["method"].as_str()), (Some(2), Some("tools/list")));
        let done: Value = serde_json::from_str(INITIALIZED).unwrap();
        assert!(done.get("id").is_none(), "a notification");
        for line in [initialize(), tools_list(), INITIALIZED.to_owned()] {
            assert!(!line.contains('\n'), "one message, one line");
        }
    }

    /// #631: a server's answers say that it is ready and how many tools it offers; its refusal
    /// is told in its own words; everything else it prints is not an answer.
    #[test]
    fn a_servers_lines_say_ready_its_tools_or_its_refusal() {
        let ready = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}"#;
        assert_eq!(hear(ready), Heard::Ready);
        let tools = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"},{"name":"b"}]}}"#;
        assert_eq!(hear(tools), Heard::Tools { count: 2, more: false });
        let paged =
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"}],"nextCursor":"p2"}}"#;
        assert_eq!(hear(paged), Heard::Tools { count: 1, more: true });
        let none = r#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
        assert_eq!(hear(none), Heard::Tools { count: 0, more: false });
        let refused =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"Invalid\n API key"}}"#;
        assert_eq!(hear(refused), Heard::Refused("Invalid API key".into()));
        for other in [
            "Server listening on stdio",
            "",
            r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#,
            // The server's own request with an id of ours is still its request.
            r#"{"jsonrpc":"2.0","id":1,"method":"roots/list"}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":"1","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
        ] {
            assert_eq!(hear(other), Heard::Other, "{other}");
        }
    }

    #[test]
    fn a_verdict_is_one_short_line() {
        assert_eq!(Verdict::Works { tools: 12, more: false }.line(), "Works \u{b7} 12 tools");
        assert_eq!(Verdict::Works { tools: 1, more: false }.line(), "Works \u{b7} 1 tool");
        assert_eq!(Verdict::Works { tools: 50, more: true }.line(), "Works \u{b7} 50+ tools");
        assert!(Verdict::Works { tools: 0, more: false }.ok());
        let failed = ended("exit code 1: npm error 404  Not Found\n  @x/y", false);
        assert_eq!(failed.line(), "Did not start: exit code 1: npm error 404 Not Found @x/y");
        assert!(!failed.ok());
        assert_eq!(ended("", true).line(), "Started, then ended");
        assert_eq!(timed_out(false).line(), "No answer in time");
        assert_eq!(timed_out(true).line(), "Started, but listed no tools in time");
        let long = one_line(&"word ".repeat(100));
        assert_eq!(long.chars().count(), 121, "cut for a row");
        assert_eq!(one_line("a\u{1b}[31mb\tc"), "a[31mb c");
    }

    /// #631: an address answers, asks for a sign-in the agent does, or does not answer.
    #[test]
    fn an_address_answers_asks_for_a_sign_in_or_does_not() {
        assert_eq!(address_verdict(200), Verdict::Answers);
        assert_eq!(address_verdict(406), Verdict::Answers);
        assert_eq!(address_verdict(401), Verdict::SignIn);
        assert_eq!(address_verdict(403), Verdict::SignIn);
        assert_eq!(address_verdict(0).line(), "No answer");
        assert_eq!(address_verdict(404).line(), "Answers with an error (HTTP 404)");
        assert_eq!(address_verdict(502).line(), "Answers with an error (HTTP 502)");
        assert!(Verdict::SignIn.ok() && Verdict::Answers.ok() && !address_verdict(0).ok());
    }
}
