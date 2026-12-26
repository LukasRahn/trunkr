//! The MCP library's test of an installed server (#631): what the app says to a server it
//! started, and what the server's lines mean. UI-free and without a process: the app starts the
//! program as the helper would (`mcp_library::spawn_reply`'s command and keys), writes
//! [`initialize`], waits for [`Heard::Ready`], writes [`INITIALIZED`] and [`tools_list`], and
//! ends it at [`Heard::Tools`]. A server at an address is asked the same over HTTP
//! (`trunkr_mcp::probe`); what an HTTP status in place of its answer means is [`address_verdict`].

use serde_json::{Value, json};

use crate::mcp_library::hidden_char;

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
            "clientInfo": {"name": "trunkr", "version": "1"}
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

/// How many of a server's tools are kept by name.
const MAX_NAMED: usize = 200;

/// The tools a server listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    pub count: usize,
    /// It has more pages of them, which are not asked for.
    pub more: bool,
    /// Their names in its order, each on one line, [`MAX_NAMED`] at most.
    pub names: Vec<String>,
}

impl Tools {
    /// The first of their names that have room in `room` characters and how many there are
    /// besides ("create_issue, list_issues \u{2026} 20 more"); `None` without a name.
    pub fn named(&self, room: usize) -> Option<String> {
        let mut line = self.names.first()?.clone();
        let mut shown = 1;
        for name in &self.names[1..] {
            if line.chars().count() + name.chars().count() + 2 > room {
                break;
            }
            line = format!("{line}, {name}");
            shown += 1;
        }
        let rest = self.count.saturating_sub(shown);
        Some(match (rest, self.more) {
            (0, false) => line,
            (0, true) => format!("{line} \u{2026} and more"),
            (rest, more) => format!("{line} \u{2026} {rest}{} more", if more { "+" } else { "" }),
        })
    }
}

/// What one line of the server means to the test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// It answered `initialize`.
    Ready,
    /// It listed its tools.
    Tools(Tools),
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
    let tools = result.get("tools").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let more = result.get("nextCursor").is_some_and(|c| c.as_str().is_some_and(|c| !c.is_empty()));
    let names = tools.iter().filter_map(|tool| tool.get("name")?.as_str()).map(one_line);
    let names = names.filter(|name| !name.is_empty()).take(MAX_NAMED).collect();
    Heard::Tools(Tools { count: tools.len(), more, names })
}

/// A reason on one line, short enough for a row: a server's own words may be anything. Nothing in
/// it that does not show as itself.
pub fn one_line(text: &str) -> String {
    line_of(text, 120)
}

/// Why a server did not start in its agent, as the helper tells it: [`one_line`], longer.
pub fn start_failure(text: &str) -> String {
    let said = line_of(text, 200);
    if said.is_empty() { "Did not start".into() } else { format!("Did not start: {said}") }
}

fn line_of(text: &str, most: usize) -> String {
    let line: String = text.chars().filter(|&c| c.is_whitespace() || !hidden_char(c)).collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(most) {
        Some((at, _)) => format!("{}\u{2026}", &line[..at]),
        None => line,
    }
}

/// What a test came to, for the server's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It listed its tools.
    Works(Tools),
    /// An address that answers, without a word of its tools.
    Answers,
    /// An address that answers and wants a sign-in.
    SignIn,
    /// An address that refuses the key it was sent; with why, where it knows the key and says no
    /// all the same.
    Refused(Option<String>),
    /// It did not: why.
    Failed(String),
    /// Its program could not be started.
    NoStart {
        why: String,
        /// The system's own words, in the language of the system.
        said: String,
    },
}

impl Verdict {
    pub fn ok(&self) -> bool {
        !matches!(self, Verdict::Failed(_) | Verdict::Refused(_) | Verdict::NoStart { .. })
    }

    /// Program `name`, which `e` is said of.
    pub fn no_start(name: &str, e: &std::io::Error) -> Verdict {
        let why = match e.kind() {
            std::io::ErrorKind::NotFound => not_found(name),
            _ => format!("Could not start {name}"),
        };
        Verdict::NoStart { why, said: one_line(&e.to_string()) }
    }

    /// What there is to say besides its line, for a tooltip.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Verdict::NoStart { said, .. } => Some(said),
            _ => None,
        }
    }

    /// The row's line.
    pub fn line(&self) -> String {
        match self {
            Verdict::Works(Tools { count: 1, more: false, .. }) => "Works \u{b7} 1 tool".into(),
            Verdict::Works(Tools { count, more, .. }) => {
                format!("Works \u{b7} {count}{} tools", if *more { "+" } else { "" })
            }
            Verdict::Answers => "Answers".into(),
            Verdict::SignIn => "Needs sign-in".into(),
            Verdict::Refused(_) => "Refuses the stored key".into(),
            Verdict::Failed(why) | Verdict::NoStart { why, .. } => why.clone(),
        }
    }
}

/// Program `name` is not on this computer.
pub fn not_found(name: &str) -> String {
    format!("Program not found: {name}")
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

/// What an address's refusal of `initialize` means: `status` is its HTTP status, 0 for no answer at
/// all.
pub fn address_verdict(status: u16) -> Verdict {
    match status {
        0 => Verdict::Failed("No answer".into()),
        401 | 403 => Verdict::SignIn,
        // It is there and speaks HTTP; what it thinks of a request without a session is its own.
        200..=299 | 400 | 405 | 406 => Verdict::Answers,
        404 => Verdict::Failed("Nothing at this address (404). Check the path.".into()),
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
        assert_eq!(init["params"]["clientInfo"]["name"], "trunkr");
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
        let heard = |count, more, names: &[&str]| {
            let names = names.iter().map(|n| (*n).to_owned()).collect();
            Heard::Tools(Tools { count, more, names })
        };
        assert_eq!(hear(tools), heard(2, false, &["a", "b"]));
        let paged =
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"}],"nextCursor":"p2"}}"#;
        assert_eq!(hear(paged), heard(1, true, &["a"]));
        let odd = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a\u202e\n b"},{},7]}}"#;
        assert_eq!(hear(odd), heard(3, false, &["a b"]), "a name is text on one line");
        let none = r#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
        assert_eq!(hear(none), heard(0, false, &[]));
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
        let works = |count, more| Verdict::Works(Tools { count, more, names: Vec::new() });
        assert_eq!(works(12, false).line(), "Works \u{b7} 12 tools");
        assert_eq!(works(1, false).line(), "Works \u{b7} 1 tool");
        assert_eq!(works(50, true).line(), "Works \u{b7} 50+ tools");
        assert!(works(0, false).ok());
        let failed = ended("exit code 1: npm error 404  Not Found\n  @x/y", false);
        assert_eq!(failed.line(), "Did not start: exit code 1: npm error 404 Not Found @x/y");
        assert!(!failed.ok());
        assert_eq!(ended("", true).line(), "Started, then ended");
        assert_eq!(timed_out(false).line(), "No answer in time");
        assert_eq!(timed_out(true).line(), "Started, but listed no tools in time");
        let long = one_line(&"word ".repeat(100));
        assert_eq!(long.chars().count(), 121, "cut for a row");
        assert_eq!(one_line("a\u{1b}[31mb\tc"), "a[31mb c");
        assert_eq!(start_failure(" npx \r\n is not here "), "Did not start: npx is not here");
        assert_eq!(start_failure("\u{200b}"), "Did not start");
        assert_eq!(start_failure(&"x".repeat(500)).chars().count(), 216);
    }

    #[test]
    fn the_tools_are_named_as_far_as_there_is_room() {
        let tools = |count, more, names: &[&str]| {
            let names = names.iter().map(|n| (*n).to_owned()).collect();
            Tools { count, more, names }.named(20)
        };
        assert_eq!(tools(0, false, &[]), None);
        assert_eq!(tools(2, false, &["read", "write"]).as_deref(), Some("read, write"));
        assert_eq!(
            tools(23, false, &["create_issue", "list", "get_issue"]).as_deref(),
            Some("create_issue, list \u{2026} 21 more")
        );
        assert_eq!(tools(1, true, &["read"]).as_deref(), Some("read \u{2026} and more"));
        assert_eq!(
            tools(50, true, &["a_name_longer_than_the_room"]).as_deref(),
            Some("a_name_longer_than_the_room \u{2026} 49+ more")
        );
    }

    /// #631: an address answers, asks for a sign-in the agent does, or does not answer.
    #[test]
    fn an_address_answers_asks_for_a_sign_in_or_does_not() {
        assert_eq!(address_verdict(200), Verdict::Answers);
        assert_eq!(address_verdict(406), Verdict::Answers);
        assert_eq!(address_verdict(401), Verdict::SignIn);
        assert_eq!(address_verdict(403), Verdict::SignIn);
        assert_eq!(address_verdict(0).line(), "No answer");
        // What the system says of a program is in the system's language: only a tooltip has it.
        let away = std::io::Error::new(std::io::ErrorKind::NotFound, "Pfad nicht gefunden");
        let away = Verdict::no_start("srv", &away);
        assert_eq!((away.line().as_str(), away.ok()), ("Program not found: srv", false));
        assert_eq!(away.detail(), Some("Pfad nicht gefunden"));
        let nothing = "Nothing at this address (404). Check the path.";
        assert_eq!(address_verdict(404).line(), nothing);
        assert_eq!(address_verdict(502).line(), "Answers with an error (HTTP 502)");
        assert!(Verdict::SignIn.ok() && Verdict::Answers.ok() && !address_verdict(0).ok());
    }
}
