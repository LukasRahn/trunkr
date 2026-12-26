//! A server on this computer for tests: it hears each request whole and answers what the test says.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// A request as the server heard it.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    /// GET, POST or DELETE.
    pub method: String,
    pub path: String,
    /// Their names in small letters.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Asked {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(own, _)| own == name).map(|(_, value)| value.as_str())
    }

    /// The method of the message in it, "" for none.
    pub fn says(&self) -> String {
        let message = serde_json::from_str::<serde_json::Value>(&self.body).unwrap_or_default();
        message["method"].as_str().unwrap_or_default().to_owned()
    }

    /// The id of the message in it, as JSON.
    pub fn id(&self) -> String {
        let message = serde_json::from_str::<serde_json::Value>(&self.body).unwrap_or_default();
        message["id"].to_string()
    }
}

/// Where a request is answered; not answered, its connection just ends.
pub struct Reply {
    to: TcpStream,
    streams: bool,
}

impl Reply {
    /// The whole answer. `more`: headers of it, each with its line's end.
    pub fn whole(&mut self, status: u16, kind: &str, more: &str, body: &str) {
        let length = body.len();
        let head = format!("HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\n{more}");
        let _ = write!(self.to, "{head}content-length: {length}\r\n\r\n{body}");
    }

    pub fn json(&mut self, more: &str, body: &str) {
        self.whole(200, "application/json", more, body);
    }

    /// The answer `result` to the request `id`.
    pub fn result(&mut self, more: &str, id: &str, result: &str) {
        self.json(more, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#));
    }

    /// Only a status.
    pub fn status(&mut self, status: u16) {
        self.whole(status, "text/plain", "", "");
    }

    /// The head of a stream, whose events [`Reply::event`] sends. Without [`Reply::end`] it breaks
    /// off with the reply.
    pub fn stream(&mut self) {
        self.streams = true;
        let head = "HTTP/1.1 200 X\r\ncontent-type: text/event-stream\r\nconnection: close\r\n";
        let _ = write!(self.to, "{head}transfer-encoding: chunked\r\n\r\n");
    }

    pub fn event(&mut self, lines: &str) {
        let event = format!("{lines}\n\n");
        let _ = write!(self.to, "{:x}\r\n{event}\r\n", event.len());
    }

    pub fn end(&mut self) {
        let _ = write!(self.to, "0\r\n\r\n");
    }

    /// Waits until the other side is gone; false after 20 s.
    pub fn until_gone(&mut self) -> bool {
        let _ = self.to.set_read_timeout(Some(Duration::from_secs(20)));
        match self.to.read(&mut [0; 16]) {
            Ok(read) => read == 0,
            Err(e) => {
                !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
            }
        }
    }
}

/// A server that wants a sign-in, and has it beside itself under `/auth`. Its tokens are `access-0`,
/// `access-1` and so on, each with a `refresh-0`; the last one given is good, and shows two tools.
/// `change` gets what is asked ("mcp" without a good token, "about", "doors", "register", "page",
/// "token", "revoke"), the server's place, and the answer to make another one of: a `status` in it
/// is the answer's.
pub fn with_sign_in(change: impl Fn(&str, &str, &mut Value) + Send + Sync + 'static) -> Server {
    let given = AtomicUsize::new(0);
    Server::start(move |asked, reply| {
        let place = format!("http://{}", asked.header("host").unwrap_or_default());
        let last = given.load(Ordering::SeqCst).checked_sub(1);
        let good = last.map(|n| format!("Bearer access-{n}"));
        let auth = |path: &str| format!("{place}/auth/{path}");
        let (what, mut said) = match asked.path.split('?').next().unwrap_or_default() {
            "/mcp" if good.is_some() && asked.header("authorization") == good.as_deref() => {
                return match &*asked.says() {
                    "initialize" => reply.result("", &asked.id(), "{}"),
                    "tools/list" => {
                        let tools = r#"{"tools":[{"name":"find"},{"name":"read"}]}"#;
                        reply.result("", &asked.id(), tools);
                    }
                    _ => reply.status(202),
                };
            }
            "/mcp" => ("mcp", json!({"status": 401})),
            "/about" => {
                let own = json!({"resource": format!("{place}/mcp"), "scopes_supported": ["all"],
                    "authorization_servers": [format!("{place}/auth")]});
                ("about", own)
            }
            "/.well-known/oauth-authorization-server/auth" => {
                let own = json!({
                    "issuer": format!("{place}/auth"),
                    "authorization_endpoint": auth("page"),
                    "token_endpoint": auth("token"),
                    "registration_endpoint": auth("register"),
                    "revocation_endpoint": auth("revoke"),
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["read", "offline_access"],
                    "authorization_response_iss_parameter_supported": true,
                });
                ("doors", own)
            }
            "/auth/register" => ("register", json!({"client_id": "app"})),
            "/auth/page" => ("page", json!({})),
            "/auth/token" => {
                let n = given.fetch_add(1, Ordering::SeqCst);
                let own = json!({"access_token": format!("access-{n}"), "token_type": "Bearer",
                    "refresh_token": format!("refresh-{n}"), "expires_in": 3600});
                ("token", own)
            }
            "/auth/revoke" => ("revoke", json!({})),
            _ => ("other", json!({"status": 404})),
        };
        change(what, &place, &mut said);
        let status = said.get("status").and_then(Value::as_u64).unwrap_or(200) as u16;
        let wants = format!(
            "www-authenticate: Basic realm=\"a, b\", Bearer error=\"none\", \
             resource_metadata=\"{place}/about\", scope=\"read write\"\r\n"
        );
        let more = if status == 401 { wants.as_str() } else { "" };
        reply.whole(status, "application/json", more, &said.to_string());
    })
}

/// The browser at `page` of such a sign-in once the user is done there: it goes back where the page's
/// address says, with `query`, and this is what it shows then.
pub fn come_back(page: &str, query: &str) -> String {
    let page = url::Url::parse(page).unwrap();
    let sent: HashMap<String, String> = page.query_pairs().into_owned().collect();
    let to = url::Url::parse(&sent["redirect_uri"]).unwrap();
    let issuer = format!("{}/auth", page.origin().ascii_serialization());
    let issuer: String = url::form_urlencoded::byte_serialize(issuer.as_bytes()).collect();
    let query = format!("{query}&state={}&iss={issuer}", sent["state"]);
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, to.port().unwrap())).unwrap();
    write!(stream, "GET {}?{query} HTTP/1.1\r\nhost: here\r\n\r\n", to.path()).unwrap();
    let mut shown = String::new();
    let _ = stream.read_to_string(&mut shown);
    shown
}

/// The server, until it is dropped.
pub struct Server {
    at: SocketAddr,
    asked: Arc<Mutex<Vec<Asked>>>,
    over: Arc<AtomicBool>,
    listens: Option<thread::JoinHandle<()>>,
}

impl Server {
    /// Answers each request with `answer`, each connection on a thread of its own.
    pub fn start(answer: impl Fn(&Asked, &mut Reply) + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let at = listener.local_addr().unwrap();
        let (asked, over) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let answer = Arc::new(answer);
        let (heard, ends) = (asked.clone(), over.clone());
        let listens = thread::spawn(move || {
            for stream in listener.incoming() {
                if ends.load(Ordering::Relaxed) {
                    break;
                }
                let (Ok(stream), answer, heard) = (stream, answer.clone(), heard.clone()) else {
                    continue;
                };
                thread::spawn(move || serve(stream, &heard, &*answer));
            }
        });
        Server { at, asked, over, listens: Some(listens) }
    }

    /// The address of its MCP server.
    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.at)
    }

    /// The same place without the path.
    pub fn place(&self) -> String {
        format!("http://{}", self.at)
    }

    /// What it was asked so far.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        // Its listener waits for a connection. Once it has gone, nobody is taken any more.
        if TcpStream::connect(self.at).is_ok()
            && let Some(listens) = self.listens.take()
        {
            let _ = listens.join();
        }
    }
}

fn serve(stream: TcpStream, heard: &Mutex<Vec<Asked>>, answer: &impl Fn(&Asked, &mut Reply)) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_nodelay(true);
    let Ok(read) = stream.try_clone() else { return };
    let (mut read, mut reply) = (BufReader::new(read), Reply { to: stream, streams: false });
    while let Some(asked) = request(&mut read) {
        heard.lock().unwrap_or_else(PoisonError::into_inner).push(asked.clone());
        answer(&asked, &mut reply);
        if reply.streams {
            break;
        }
    }
}

fn request(read: &mut impl BufRead) -> Option<Asked> {
    let line = |read: &mut dyn BufRead| {
        let mut line = String::new();
        read.read_line(&mut line).ok().filter(|read| *read > 0)?;
        Some(line.trim_end().to_owned())
    };
    let first = line(read)?;
    let mut words = first.split(' ').map(str::to_owned);
    let mut asked = Asked { method: words.next()?, path: words.next()?, ..Asked::default() };
    loop {
        let header = line(read)?;
        let Some((name, value)) = header.split_once(':') else { break };
        asked.headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length = asked.header("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    read.read_exact(&mut body).ok()?;
    asked.body = String::from_utf8_lossy(&body).into_owned();
    Some(asked)
}
