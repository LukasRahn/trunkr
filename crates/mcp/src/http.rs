//! MCP's Streamable HTTP: a message is one POST, and its answer is JSON or a stream of events, read
//! as it comes. What goes wrong is told apart by what may be done about it ([`Fault`]): a message
//! the server cannot have run may be sent again, any other never.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use trunkr_core::browser_pane::is_local_url;
use trunkr_core::mcp_library::{header_token, same_origin};
use trunkr_core::mcp_probe::one_line;
use ureq::http::{HeaderValue, Request, Response};
use ureq::unversioned::transport::{ConnectProxyConnector, Connector as _, RustlsConnector};
use url::Url;

use crate::tcp::{Names, Tcp};

/// More than one message is: a longer line or answer is not read.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// How much of a refusal is read: its reason.
const MAX_REFUSAL: usize = 64 * 1024;
/// How long finding the server, and connecting to it, may each take.
const CONNECT: Duration = Duration::from_secs(10);
/// How often a server may send a message on to another address of its own.
const MOVES: usize = 5;

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
/// Where a message since 2026-07-28 says its version.
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";

/// Where a server is, and what each message to it carries.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    pub url: String,
    /// Its keys, in the clear.
    pub headers: Vec<(String, String)>,
    /// From then on, in ms since the epoch, the headers are to be asked for anew.
    pub until: Option<u64>,
}

impl Address {
    /// The server's host, for a line about it.
    fn host(&self) -> String {
        let url = Url::parse(&self.url).ok();
        url.and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
    }
}

/// What a message says of itself in its headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub session: Option<String>,
    pub version: Option<String>,
    /// What it asks for, repeated for whoever routes it (since 2026-07-28).
    pub mirrored: Vec<(String, String)>,
}

/// The version `message` names itself, as each one does since 2026-07-28.
pub fn own_version(message: &Value) -> Option<&str> {
    message.get("params")?.get("_meta")?.get(META_VERSION)?.as_str()
}

/// Per tool, the arguments a call of it repeats in its headers: the header, and the names that lead
/// to the argument.
pub type Mirrors = HashMap<String, Vec<(String, Vec<String>)>>;

/// The [`Mirrors`] of a server's answer to `tools/list`.
pub fn mirrors(answer: &Value) -> Mirrors {
    fn walk(schema: &Value, way: &mut Vec<String>, found: &mut Vec<(String, Vec<String>)>) {
        for (name, inner) in
            schema.get("properties").and_then(Value::as_object).into_iter().flatten()
        {
            way.push(name.clone());
            let header = inner.get("x-mcp-header").and_then(Value::as_str);
            if let Some(header) = header.filter(|header| header_token(header)) {
                found.push((format!("mcp-param-{}", header.to_ascii_lowercase()), way.clone()));
            }
            walk(inner, way, found);
            way.pop();
        }
    }
    let tools = answer.get("result").and_then(|r| r.get("tools")?.as_array());
    let of = |tool: &Value| {
        let mut found = Vec::new();
        walk(tool.get("inputSchema")?, &mut Vec::new(), &mut found);
        Some((tool.get("name")?.as_str()?.to_owned(), found)).filter(|(_, found)| !found.is_empty())
    };
    tools.into_iter().flatten().filter_map(of).collect()
}

impl Head {
    /// The head of a message that says its version itself; `None`: it is one of a session.
    pub fn of(message: &Value, mirrors: &Mirrors) -> Option<Head> {
        let version = Some(own_version(message)?.to_owned());
        let mut mirrored = Vec::new();
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
        mirrored.push(("mcp-method".to_owned(), in_a_header(method)));
        let params = message.get("params");
        let param = |key: &str| params.and_then(|p| p.get(key)).and_then(Value::as_str);
        let name = match method {
            "tools/call" | "prompts/get" => param("name"),
            "resources/read" => param("uri"),
            _ => None,
        };
        if let Some(name) = name {
            mirrored.push(("mcp-name".to_owned(), in_a_header(name)));
        }
        for (header, way) in name.and_then(|name| mirrors.get(name)).into_iter().flatten() {
            let mut at = params.and_then(|p| p.get("arguments"));
            for name in way {
                at = at.and_then(|v| v.get(name));
            }
            let value = match at {
                Some(Value::String(text)) => in_a_header(text),
                Some(value @ (Value::Bool(_) | Value::Number(_))) => value.to_string(),
                _ => continue,
            };
            mirrored.push((header.clone(), value));
        }
        Some(Head { session: None, version, mirrored })
    }
}

/// `text` as a header holds it: itself while it is plain letters and signs, else in MCP's wrapping.
fn in_a_header(text: &str) -> String {
    let plain = text.chars().all(|c| (' '..='~').contains(&c) || c == '\t');
    let bare = text.trim_matches([' ', '\t']) == text;
    let wrapped = text.starts_with("=?base64?") && text.ends_with("?=");
    match plain && bare && !wrapped {
        true => text.to_owned(),
        false => format!("=?base64?{}?=", STANDARD.encode(text)),
    }
}

/// Why a message has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// No connection came about: nothing was sent.
    Unreached(String),
    /// It wants a sign-in, or another one. `keyed`: it was sent a key.
    Unauthorized { keyed: bool },
    /// The session is over: the server ran nothing of it.
    NoSession,
    /// The server's refusal, with its reason.
    Refused { status: u16, body: String },
    /// Anything else, in one line. The server may have run the message.
    Broken(String),
    /// It was not sent, for a reason the app gave.
    Said(String),
}

impl Fault {
    /// It, in one line.
    pub fn line(&self) -> String {
        match self {
            Fault::Unreached(line) | Fault::Broken(line) | Fault::Said(line) => line.clone(),
            Fault::Unauthorized { keyed: false } => {
                "The server wants a sign-in: see Trunkr's Library".into()
            }
            Fault::Unauthorized { keyed: true } => {
                "The server refuses its stored key or sign-in: see Trunkr's Library".into()
            }
            Fault::NoSession => "The server has ended the session".into(),
            Fault::Refused { status, .. } => match self.reason() {
                Some(why) => format!(
                    "The server refused: {}",
                    one_line(why["message"].as_str().unwrap_or_default())
                ),
                None => format!("The server answered with an error (HTTP {status})"),
            },
        }
    }

    /// The error a refusal has in the protocol's own words.
    fn reason(&self) -> Option<Value> {
        let Fault::Refused { body, .. } = self else { return None };
        let error = serde_json::from_str::<Value>(body).ok()?.get("error")?.clone();
        (error.get("code")?.is_number() && error.get("message")?.is_string()).then_some(error)
    }

    /// The answer to the request `id` that says so: the server's own error where it gave one.
    pub fn answer(&self, id: &Value) -> String {
        let error = self.reason();
        let error = error.unwrap_or_else(|| json!({"code": -32000, "message": self.line()}));
        json!({"jsonrpc": "2.0", "id": id, "error": error}).to_string()
    }
}

/// What came back for a message.
pub struct Answer {
    /// The session it opened.
    pub session: Option<String>,
    pub body: Body,
}

pub enum Body {
    /// It was taken, and there is nothing to say.
    Nothing,
    Json(String),
    Events(Events),
}

/// The messages in `text`, one or a list of them, each on one line.
pub fn messages(text: &str) -> Vec<(String, Value)> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(all)) => all.into_iter().map(|m| (m.to_string(), m)).collect(),
        // Between its words alone: a line end in a text is written as an escape.
        Ok(one @ Value::Object(_)) => vec![(text.trim().replace(['\r', '\n'], " "), one)],
        _ => Vec::new(),
    }
}

/// A way to a server: one connection that is kept for the next message. A message in a clone of it
/// ends at [`Client::cut`].
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
}

impl Client {
    /// For servers at `url`'s place: https with the system's certificates and proxy, or one on this
    /// computer, which answers in plain http and which no proxy is asked for.
    pub fn new(url: &str) -> Client {
        let local = is_local_url(url);
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .proxy(if local { None } else { ureq::Proxy::try_from_env() })
            .https_only(!local)
            .http_status_as_error(false)
            // Followed here, and never to another place: the message has the user's keys.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_resolve(Some(CONNECT))
            .timeout_connect(Some(CONNECT))
            .user_agent("Trunkr")
            .tls_config(tls)
            .build();
        let ways =
            ().chain(ConnectProxyConnector::default()).chain(Tcp).chain(RustlsConnector::default());
        Client { agent: ureq::Agent::with_parts(config, ways, Names::default()) }
    }

    /// Ends what is under way on it, at once; it is of no use after that.
    pub fn cut(self) {
        self.agent.shutdown();
    }

    /// Sends one message; `limit` is for all of it and its answer.
    pub fn post(
        &self,
        address: &Address,
        head: &Head,
        message: &str,
        limit: Option<Duration>,
    ) -> Result<Answer, Fault> {
        let accept = "application/json, text/event-stream";
        let own = [("accept", accept), ("content-type", "application/json")];
        let wait = Wait { limit, quiet: None };
        let response = self.send("POST", address, head, &own, Some(message), wait)?;
        let session = header(&response, SESSION);
        let body = match is_stream(&response) {
            true => Body::Events(Events::new(response.into_body().into_reader())),
            false => match read(response, MAX_LINE) {
                Ok(text) if text.trim().is_empty() => Body::Nothing,
                Ok(text) => Body::Json(text),
                Err(_) => return Err(broke_off(address)),
            },
        };
        Ok(Answer { session, body })
    }

    /// Opens the stream of what the server says by itself, or, with `last` the last event of a
    /// stream that broke off, the rest of that one.
    pub fn listen(
        &self,
        address: &Address,
        head: &Head,
        last: Option<&str>,
        wait: Wait,
    ) -> Result<Events, Fault> {
        let mut own = vec![("accept", "text/event-stream")];
        own.extend(last.map(|last| ("last-event-id", last)));
        let response = self.send("GET", address, head, &own, None, wait)?;
        match is_stream(&response) {
            true => Ok(Events::new(response.into_body().into_reader())),
            // As good as a server without such a stream.
            false => Err(Fault::Refused { status: 405, body: String::new() }),
        }
    }

    /// Tells the server that the session is over; it need not answer.
    pub fn end(&self, address: &Address, head: &Head, limit: Duration) {
        let wait = Wait { limit: Some(limit), quiet: None };
        let _ = self.send("DELETE", address, head, &[], None, wait);
    }

    /// One request and its answer's head, at the end of the server's redirects.
    fn send(
        &self,
        method: &str,
        address: &Address,
        head: &Head,
        own: &[(&str, &str)],
        body: Option<&str>,
        wait: Wait,
    ) -> Result<Response<ureq::Body>, Fault> {
        let mut url = address.url.clone();
        for _ in 0..MOVES {
            let mut request = Request::builder().method(method).uri(&url);
            for (name, value) in own {
                request = request.header(*name, *value);
            }
            let said = [(SESSION, &head.session), (VERSION, &head.version)];
            let said = said.iter().filter_map(|(name, value)| Some((*name, value.as_deref()?)));
            let mirrored =
                head.mirrored.iter().map(|(name, value)| (name.as_str(), value.as_str()));
            for (name, value) in said.chain(mirrored) {
                request = request.header(name, value);
            }
            for (name, value) in &address.headers {
                // A log or an error never shows it.
                let mut value = HeaderValue::from_str(value).map_err(|_| unusable(address))?;
                value.set_sensitive(true);
                request = request.header(name, value);
            }
            let sent = match body {
                Some(body) => request.body(body).map(|r| self.run(r, wait)),
                None => request.body(()).map(|r| self.run(r, wait)),
            };
            let response = match sent {
                Ok(Ok(response)) => response,
                Ok(Err(e)) => return Err(not_answered(address, &e)),
                Err(_) => return Err(unusable(address)),
            };
            match response.status().as_u16() {
                200..=299 => return Ok(response),
                301 | 302 | 307 | 308 => url = moved(address, &url, &response)?,
                status => return Err(refused(address, head, status, response)),
            }
        }
        Err(Fault::Broken(format!("{} sends each message on to another address", address.host())))
    }

    fn run(
        &self,
        request: Request<impl ureq::AsSendBody>,
        wait: Wait,
    ) -> Result<Response<ureq::Body>, ureq::Error> {
        let request = self.agent.configure_request(request);
        self.agent.run(request.timeout_global(wait.limit).timeout_per_read(wait.quiet).build())
    }
}

/// How long all of a request may take, and how long the server may say nothing.
#[derive(Clone, Copy, Default)]
pub struct Wait {
    pub limit: Option<Duration>,
    pub quiet: Option<Duration>,
}

fn header(response: &Response<ureq::Body>, name: &str) -> Option<String> {
    let value = response.headers().get(name)?.to_str().ok()?;
    Some(value.to_owned()).filter(|value| !value.is_empty())
}

fn is_stream(response: &Response<ureq::Body>) -> bool {
    let kind = header(response, "content-type").unwrap_or_default();
    kind.split(';').next().is_some_and(|k| k.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// An answer's text; one longer than `most` is an error.
fn read(response: Response<ureq::Body>, most: usize) -> io::Result<String> {
    let mut bytes = Vec::new();
    response.into_body().into_reader().take(most as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > most {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Where a redirect leads, at the server's own place.
fn moved(address: &Address, from: &str, response: &Response<ureq::Body>) -> Result<String, Fault> {
    let to = header(response, "location")
        .and_then(|to| Url::parse(from).ok()?.join(&to).ok())
        .filter(|to| to.has_host());
    match to {
        Some(to) if same_origin(from, to.as_str()) => Ok(to.into()),
        Some(to) => Err(Fault::Broken(format!(
            "{} has moved to {}: change its address in Trunkr's Library",
            address.host(),
            one_line(to.host_str().unwrap_or_default())
        ))),
        None => Err(Fault::Broken(format!("{} has moved, and does not say where", address.host()))),
    }
}

fn refused(address: &Address, head: &Head, status: u16, response: Response<ureq::Body>) -> Fault {
    if status == 401 {
        return Fault::Unauthorized { keyed: !address.headers.is_empty() };
    }
    let body = read(response, MAX_REFUSAL).unwrap_or_default();
    // A 404 may also be for one unknown method; some servers answer 400 for a session they lost.
    let of_session = match status {
        404 => !body.contains("-32601"),
        400 => body.to_ascii_lowercase().contains("session"),
        _ => false,
    };
    match head.session.is_some() && of_session {
        true => Fault::NoSession,
        false => Fault::Refused { status, body },
    }
}

/// Why there is no answer at all.
fn not_answered(address: &Address, error: &ureq::Error) -> Fault {
    use ureq::{Error, Timeout};
    let host = address.host();
    match error {
        // An error of the system is one of a connection that was open ([`crate::tcp`]): whatever it
        // says, the message may have gone out.
        Error::HostNotFound
        | Error::ConnectionFailed
        | Error::ConnectProxyFailed(_)
        | Error::Timeout(Timeout::Resolve | Timeout::Connect) => {
            Fault::Unreached(format!("No connection to {host}"))
        }
        Error::Timeout(_) => Fault::Broken(format!("{host} did not answer in time")),
        Error::Rustls(_) | Error::Tls(_) => {
            Fault::Broken(format!("No secure connection to {host}: its certificate is not trusted"))
        }
        _ => broke_off(address),
    }
}

fn broke_off(address: &Address) -> Fault {
    Fault::Broken(format!("The connection to {} broke off", address.host()))
}

fn unusable(address: &Address) -> Fault {
    Fault::Broken(format!("A header for {} cannot be sent", address.host()))
}

/// A stream of events, read as it comes: what each one says.
pub struct Events {
    from: BufReader<Box<dyn Read + Send>>,
    /// The last line ended in a carriage return: a line feed right after it is of that end.
    after_cr: bool,
    /// The id of the last event that has one: where a new stream goes on.
    pub last: Option<String>,
    /// How long the server wants to be left alone before that.
    pub retry: Option<Duration>,
}

impl Events {
    pub fn new(from: impl Read + Send + 'static) -> Events {
        let from = BufReader::new(Box::new(from) as Box<dyn Read + Send>);
        Events { from, after_cr: false, last: None, retry: None }
    }

    /// The next line without its end; `None` where the stream ends, breaks off or has a line that
    /// is no message's.
    fn line(&mut self) -> Option<String> {
        let mut line = Vec::new();
        loop {
            let read = match self.from.fill_buf() {
                Ok(read) => read,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            };
            if read.is_empty() {
                return (!line.is_empty()).then(|| String::from_utf8_lossy(&line).into_owned());
            }
            if std::mem::take(&mut self.after_cr) && read[0] == b'\n' {
                self.from.consume(1);
                continue;
            }
            let end = read.iter().position(|b| matches!(b, b'\n' | b'\r'));
            line.extend_from_slice(&read[..end.unwrap_or(read.len())]);
            let used = end.map_or(read.len(), |end| end + 1);
            self.after_cr = end.is_some_and(|end| read[end] == b'\r');
            self.from.consume(used);
            if line.len() > MAX_LINE {
                return None;
            }
            if end.is_some() {
                return Some(String::from_utf8_lossy(&line).into_owned());
            }
        }
    }
}

impl Iterator for Events {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let mut data: Option<String> = None;
        loop {
            let line = match self.line() {
                Some(line) if !line.is_empty() => line,
                // Its end, which the last event of a stream may miss.
                end => match data.take().filter(|data| !data.is_empty()) {
                    Some(data) => return Some(data),
                    None if end.is_none() => return None,
                    None => continue,
                },
            };
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "data" => match &mut data {
                    Some(data) if data.len() + value.len() > MAX_LINE => return None,
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => data = Some(value.to_owned()),
                },
                "id" if !value.contains('\0') => {
                    self.last = Some(value.to_owned()).filter(|id| !id.is_empty());
                }
                "retry" => {
                    self.retry = value.parse().ok().map(Duration::from_millis).or(self.retry);
                }
                // A comment, or what the event is called: each one here is a message.
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(text: &str) -> (Vec<String>, Events) {
        let mut events = Events::new(io::Cursor::new(text.as_bytes().to_vec()));
        (events.by_ref().collect(), events)
    }

    #[test]
    fn a_stream_is_read_event_by_event_whatever_ends_its_lines() {
        for end in ["\n", "\r\n", "\r"] {
            let text = [
                ": hello",
                "",
                "id: 7",
                "retry: 250",
                "data:",
                "",
                "event: message",
                "data: {\"a\":",
                "data: 1}",
                "id: 8",
                "",
                "data:two",
                "",
                "data: {\"cut\"",
            ];
            let (said, stream) = events(&text.join(end));
            assert_eq!(said, ["{\"a\":\n1}", "two", "{\"cut\""], "{end:?}");
            assert_eq!(stream.last.as_deref(), Some("8"));
            assert_eq!(stream.retry, Some(Duration::from_millis(250)));
        }
        assert_eq!(messages("{\"cut\"").len(), 0, "what broke off is no message");
        let both = messages("[{\"id\":1},{\"id\":2}]");
        assert_eq!(
            both.iter().map(|(line, _)| &**line).collect::<Vec<_>>(),
            [r#"{"id":1}"#, r#"{"id":2}"#]
        );
        assert_eq!(messages("{\r\n\"id\": 3\n}")[0].0, r#"{  "id": 3 }"#, "one line each");
    }

    #[test]
    fn a_message_that_names_its_version_repeats_what_it_asks_for() {
        let of =
            |text: &str, mirrors: &Mirrors| Head::of(&serde_json::from_str(text).unwrap(), mirrors);
        let session = r#"{"id":1,"method":"tools/call","params":{"name":"a"}}"#;
        assert_eq!(of(session, &Mirrors::new()), None);
        let listed = json!({"result": {"tools": [
            {"name": "find", "inputSchema": {"type": "object", "properties": {
                "region": {"type": "string", "x-mcp-header": "Region"},
                "where": {"type": "object", "properties": {
                    "deep": {"type": "integer", "x-mcp-header": "Deep"}
                }},
                "bad": {"type": "string", "x-mcp-header": "a b"},
                "plain": {"type": "string"}
            }}},
            {"name": "other", "inputSchema": {"type": "object"}}
        ]}});
        let mirrors = mirrors(&listed);
        assert_eq!(mirrors.len(), 1);
        let call = r#"{"id":1,"method":"tools/call","params":{"name":"find",
            "arguments":{"region":"K\u00f6ln","where":{"deep":3},"bad":"x","plain":"y"},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#;
        let head = of(call, &mirrors).unwrap();
        assert_eq!((head.version.as_deref(), head.session), (Some("2026-07-28"), None));
        let mut said = head.mirrored;
        said.sort();
        let want = [
            ("mcp-method", "tools/call"),
            ("mcp-name", "find"),
            ("mcp-param-deep", "3"),
            ("mcp-param-region", "=?base64?S8O2bG4=?="),
        ];
        assert_eq!(said, want.map(|(k, v)| (k.to_owned(), v.to_owned())));
        for (text, header) in [
            ("a b", "a b"),
            ("", ""),
            (" a", "=?base64?IGE=?="),
            ("a\nb", "=?base64?YQpi?="),
            ("=?base64?YQ==?=", "=?base64?PT9iYXNlNjQ/WVE9PT89?="),
        ] {
            assert_eq!(in_a_header(text), header);
        }
    }

    /// The network that goes away under an open connection may have carried the message: it is not
    /// sent again.
    #[test]
    fn only_a_connection_that_never_was_counts_as_not_reached() {
        use io::ErrorKind::{HostUnreachable, NetworkUnreachable};
        let url = "https://mcp.example.com/mcp".into();
        let address = Address { url, headers: Vec::new(), until: None };
        for kind in [HostUnreachable, NetworkUnreachable] {
            let fault = not_answered(&address, &ureq::Error::Io(kind.into()));
            assert_eq!(fault, broke_off(&address), "{kind:?}");
        }
        let fault = not_answered(&address, &ureq::Error::ConnectionFailed);
        assert!(matches!(fault, Fault::Unreached(_)), "{fault:?}");
    }

    /// A refusal is the server's own words where it speaks the protocol, and one line where not.
    #[test]
    fn what_goes_wrong_is_an_answer_to_the_agent() {
        let id = json!("a");
        let body = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32020,"message":"No\nname"}}"#;
        let refused = Fault::Refused { status: 400, body: body.into() };
        assert_eq!(refused.line(), "The server refused: No name");
        let answer: Value = serde_json::from_str(&refused.answer(&id)).unwrap();
        assert_eq!((&answer["id"], &answer["error"]["code"]), (&id, &json!(-32020)));
        let page = Fault::Refused { status: 502, body: "<html>".into() };
        let answer: Value = serde_json::from_str(&page.answer(&id)).unwrap();
        assert_eq!(answer["error"]["message"], "The server answered with an error (HTTP 502)");
        assert_eq!(answer["error"]["code"], -32000);
    }
}
