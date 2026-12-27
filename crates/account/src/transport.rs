//! The one place the account talks HTTP: JSON in and out, a 10 s timeout unless a request asks for
//! another, never an error. Status 0 = no answer. Behind a trait, so the manager's tests run
//! without a network.

use serde_json::{Map, Value};
use std::time::Duration;
use trunkr_secrets::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Get,
    Post,
    Put,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
        }
    }
}

pub struct Request {
    pub method: Method,
    pub url: String,
    /// Sent as `authorization: Bearer <token>`.
    pub token: Option<Zeroizing<String>>,
    /// Sent as JSON with its content type. A request without a body sends neither: the server
    /// refuses an empty body that claims to be JSON.
    pub body: Option<Value>,
    /// The whole request's time, `None` for [`REQUEST_TIMEOUT`]: the memory notes' route moves up
    /// to 4 MiB (#280).
    pub timeout: Option<Duration>,
}

pub struct Response {
    /// 0 = no answer (offline, a timeout, a refused connection, TLS).
    pub status: u16,
    /// The parsed body; `{}` when it is not JSON.
    pub json: Value,
}

impl Response {
    pub fn no_answer() -> Response {
        Response { status: 0, json: Value::Object(Map::new()) }
    }
}

pub trait Transport: Send + Sync {
    fn send(&self, req: &Request) -> Response;
}

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// HTTPS through the system's certificate store and proxy (`HTTPS_PROXY`/`NO_PROXY`, and on Windows
/// the system setting). A redirect is followed without the token (ureq's default).
pub struct HttpTransport {
    agent: ureq::Agent,
}

impl HttpTransport {
    /// HTTPS only, redirects too (#511), but in a debug build, whose `TRUNKR_API_URL` may name
    /// a local `http://` server.
    pub fn new() -> HttpTransport {
        HttpTransport::with_https_only(!cfg!(debug_assertions))
    }

    /// Plain http too, in every build, and no proxy: for an address on this computer only,
    /// which a local server answers in http (an MCP server's Test, #908). A system proxy would
    /// take the request away from this computer. Never for the account's server.
    pub fn local() -> HttpTransport {
        HttpTransport::build(false, None)
    }

    fn with_https_only(only: bool) -> HttpTransport {
        HttpTransport::build(only, ureq::Proxy::try_from_env())
    }

    fn build(only: bool, proxy: Option<ureq::Proxy>) -> HttpTransport {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .proxy(proxy)
            .timeout_global(Some(REQUEST_TIMEOUT))
            // A 4xx is an answer with a body, not an error.
            .http_status_as_error(false)
            .https_only(only)
            .tls_config(tls)
            .build()
            .into();
        HttpTransport { agent }
    }
}

impl HttpTransport {
    /// `request` with its own `timeout`, else the agent's.
    fn run(
        &self,
        request: ureq::http::Request<impl ureq::AsSendBody>,
        timeout: Option<Duration>,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        match timeout {
            Some(t) => self
                .agent
                .run(self.agent.configure_request(request).timeout_global(Some(t)).build()),
            None => self.agent.run(request),
        }
    }
}

impl Default for HttpTransport {
    fn default() -> Self {
        HttpTransport::new()
    }
}

impl Transport for HttpTransport {
    fn send(&self, req: &Request) -> Response {
        let mut builder = ureq::http::Request::builder().method(req.method.as_str()).uri(&req.url);
        if let Some(token) = &req.token {
            builder = builder.header("authorization", format!("Bearer {}", token.as_str()));
        }
        let result = match &req.body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(body.to_string())
                .map(|r| self.run(r, req.timeout)),
            // Said to be empty: ureq sends a body it knows no length of in chunks, and the server
            // refuses chunks without a content type.
            None if req.method != Method::Get => {
                builder.header("content-length", "0").body(()).map(|r| self.run(r, req.timeout))
            }
            None => builder.body(()).map(|r| self.run(r, req.timeout)),
        };
        let Ok(Ok(mut res)) = result else { return Response::no_answer() };
        let status = res.status().as_u16();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        let json = serde_json::from_str(&text).unwrap_or_else(|_| Value::Object(Map::new()));
        Response { status, json }
    }
}

/// A fake server for the manager's tests and the app's account views.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::{Method, Request, Response, Transport};
    use serde_json::Value;
    use std::sync::{Mutex, PoisonError};

    /// A request as the fake server saw it, its URL without the `http://test` base.
    #[derive(Clone, Debug)]
    pub struct Call {
        pub method: Method,
        pub path: String,
        pub token: Option<String>,
        pub body: Option<Value>,
        pub timeout: Option<std::time::Duration>,
    }

    impl Call {
        /// The body, `null` for none.
        pub fn json(&self) -> &Value {
            self.body.as_ref().unwrap_or(&Value::Null)
        }
    }

    type Handler = Box<dyn Fn(&Call) -> Response + Send + Sync>;

    /// Answers each request with `handler` and keeps every call.
    pub struct Fake {
        handler: Handler,
        calls: Mutex<Vec<Call>>,
    }

    impl Fake {
        pub fn new(handler: impl Fn(&Call) -> Response + Send + Sync + 'static) -> Fake {
            Fake { handler: Box::new(handler), calls: Mutex::new(Vec::new()) }
        }

        pub fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
        }
    }

    impl Transport for Fake {
        fn send(&self, req: &Request) -> Response {
            let call = Call {
                method: req.method,
                path: req.url.strip_prefix("http://test").unwrap_or(&req.url).to_string(),
                token: req.token.as_ref().map(|t| t.to_string()),
                body: req.body.clone(),
                timeout: req.timeout,
            };
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(call.clone());
            (self.handler)(&call)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;

    /// A one-request server: answers `status` and `body`, hands back what it received (the
    /// request line and headers lower-cased, then the body).
    fn serve(status: u16, body: &'static str) -> (String, Receiver<(Vec<String>, String)>) {
        serve_with(status, String::new(), body)
    }

    /// [`serve`] with `extra` header lines (each ending in CRLF) in its answer.
    fn serve_with(
        status: u16,
        extra: String,
        body: &'static str,
    ) -> (String, Receiver<(Vec<String>, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = channel();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end().to_string();
                if line.is_empty() {
                    break;
                }
                head.push(line.to_lowercase());
            }
            let mut sent = Vec::new();
            if head.iter().any(|h| h == "transfer-encoding: chunked") {
                // Read to its end, or a body in chunks fails here and not in its test. Closed with
                // the last chunk unread, the socket resets, and a client that has not read the answer
                // yet gets no answer: status 0, a test that fails now and then.
                loop {
                    let mut size = String::new();
                    reader.read_line(&mut size).unwrap();
                    let n = usize::from_str_radix(size.trim_end(), 16).unwrap();
                    let mut chunk = vec![0; n + 2]; // the data and its CRLF
                    reader.read_exact(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    sent.extend_from_slice(&chunk[..n]);
                }
            } else {
                let len = head
                    .iter()
                    .find_map(|h| h.strip_prefix("content-length: "))
                    .map_or(0, |n| n.parse().unwrap());
                sent = vec![0; len];
                reader.read_exact(&mut sent).unwrap();
            }
            let _ = tx.send((head, String::from_utf8(sent).unwrap()));
            // A client may hang up once it has what it needs (Windows' ureq on a redirect), which
            // resets the socket under this write.
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        (url, rx)
    }

    fn request(method: Method, url: String, token: Option<&str>, body: Option<Value>) -> Request {
        Request { method, url, token: token.map(|t| Zeroizing::new(t.into())), body, timeout: None }
    }

    /// A request's own timeout holds, here shorter than the agent's: a server that answers only
    /// after it is no answer.
    #[test]
    fn a_request_with_its_own_timeout_gives_up_after_it() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/sync/memory", listener.local_addr().unwrap());
        let held = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            // Holds the connection unanswered until the client is gone.
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = (&stream).read(&mut [0; 4096]);
            let _ = (&stream).read(&mut [0; 1]);
        });
        let mut req = request(Method::Get, url, None, None);
        req.timeout = Some(std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        let r = HttpTransport::new().send(&req);
        assert_eq!(r.status, 0);
        // The server holds on for 5 s: only the request's own timeout ends it sooner.
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        held.join().unwrap();
    }

    #[test]
    fn a_body_is_sent_as_json_with_the_token() {
        let (url, rx) = serve(401, r#"{"error":"invalid-credentials"}"#);
        let body = json!({ "email": "a@b.de" });
        let r = HttpTransport::new().send(&request(
            Method::Post,
            format!("{url}/v1/login"),
            Some("tok"),
            Some(body),
        ));
        assert_eq!(r.status, 401);
        assert_eq!(r.json, json!({ "error": "invalid-credentials" }));
        let (head, sent) = rx.recv().unwrap();
        assert_eq!(head[0], "post /v1/login http/1.1");
        assert!(head.contains(&"authorization: bearer tok".to_string()), "{head:?}");
        assert!(head.contains(&"content-type: application/json".to_string()), "{head:?}");
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap(), json!({ "email": "a@b.de" }));
    }

    /// An empty body that claims to be JSON is refused by the server.
    #[test]
    fn no_body_sends_no_content_type_and_a_non_json_answer_reads_as_empty() {
        let (url, rx) = serve(200, "not json");
        let r = HttpTransport::new().send(&request(
            Method::Post,
            format!("{url}/v1/refresh"),
            Some("t"),
            None,
        ));
        assert_eq!((r.status, r.json), (200, json!({})));
        let (head, sent) = rx.recv().unwrap();
        assert!(head.iter().all(|h| !h.starts_with("content-type")), "{head:?}");
        // Sent in chunks, the server refuses it: signing out would fail.
        assert!(head.iter().all(|h| !h.starts_with("transfer-encoding")), "{head:?}");
        assert_eq!(head.iter().filter(|h| *h == "content-length: 0").count(), 1, "{head:?}");
        assert!(sent.is_empty());
    }

    #[test]
    fn get_without_a_token_sends_no_authorization() {
        let (url, rx) = serve(404, "{}");
        let r =
            HttpTransport::new().send(&request(Method::Get, format!("{url}/v1/sync"), None, None));
        assert_eq!(r.status, 404);
        let (head, _) = rx.recv().unwrap();
        assert_eq!(head[0], "get /v1/sync http/1.1");
        assert!(head.iter().all(|h| !h.starts_with("authorization")), "{head:?}");
    }

    /// The token is the account server's alone: a redirect to another host goes without it.
    #[test]
    fn a_redirect_is_followed_without_the_token() {
        let (b, to_b) = serve(200, "{}");
        let (a, to_a) = serve_with(307, format!("location: {b}/v1/sync\r\n"), "");
        let r = HttpTransport::new().send(&request(
            Method::Get,
            format!("{a}/v1/sync"),
            Some("tok"),
            None,
        ));
        assert_eq!(r.status, 200, "the redirect was not followed");
        let (head, _) = to_a.recv_timeout(REQUEST_TIMEOUT).unwrap();
        assert!(head.contains(&"authorization: bearer tok".to_string()), "{head:?}");
        let (head, _) = to_b.recv_timeout(REQUEST_TIMEOUT).unwrap();
        assert_eq!(head[0], "get /v1/sync http/1.1");
        assert!(head.iter().all(|h| !h.starts_with("authorization")), "{head:?}");
    }

    #[test]
    fn a_release_builds_transport_takes_no_plain_http() {
        // Nor a redirect to it (#511): the token and the password never go out in the clear.
        let (url, _) = serve(200, "{}");
        let r = HttpTransport::with_https_only(true).send(&request(
            Method::Post,
            format!("{url}/v1/login"),
            Some("tok"),
            Some(json!({ "password": "secret" })),
        ));
        assert_eq!(r.status, 0);
    }

    /// Acceptance (#908): a server on this computer is reached in plain http whatever the build,
    /// where a release build's own transport takes none.
    #[test]
    fn the_local_transport_reaches_plain_http() {
        let (url, _) = serve(200, "{}");
        let r = HttpTransport::local().send(&request(Method::Post, url, None, Some(json!({}))));
        assert_eq!(r.status, 200);
    }

    #[test]
    fn a_refused_connection_is_no_answer() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let r = HttpTransport::new().send(&request(
            Method::Get,
            format!("http://127.0.0.1:{port}/"),
            None,
            None,
        ));
        assert_eq!((r.status, r.json), (0, json!({})));
        let r = HttpTransport::new().send(&request(Method::Get, "not a url".into(), None, None));
        assert_eq!(r.status, 0);
    }
}
