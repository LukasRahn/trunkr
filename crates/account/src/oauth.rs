//! Sign-in through Google, GitHub, Discord, Microsoft or Apple (#544, #648), the app's half. The
//! app never talks to a provider: the browser goes to the server's `/v1/oauth/<id>/start` with this
//! flow's loopback port, a random state and a PKCE challenge, and the server sends it back to
//! `http://127.0.0.1:<port>/callback` with a one-time code, or why there is none. Only this flow
//! holds the verifier that redeems the code ([`crate::AuthManager::oauth_sign_in`]), so the code in
//! the browser's history is worth nothing to anyone else.
//!
//! What a browser comes back to ([`Loopback`]) serves the sign-ins to MCP servers too
//! ([`crate::mcp_sign_in`]).

use crate::contract::Code;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom, SystemRandom};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use trunkr_secrets::Zeroizing;

/// The providers this build has a button for, in the order shown, with their names. The server
/// says which of them it offers.
pub const PROVIDERS: [(&str, &str); 5] = [
    ("google", "Google"),
    ("github", "GitHub"),
    ("discord", "Discord"),
    ("microsoft", "Microsoft"),
    ("apple", "Apple"),
];

pub fn provider_name(id: &str) -> Option<&'static str> {
    PROVIDERS.iter().find(|(p, _)| *p == id).map(|(_, name)| *name)
}

/// How long a flow waits for the browser: as long as the server keeps its side.
pub const WAIT: Duration = Duration::from_secs(10 * 60);

/// One sign-in in the browser: the loopback it comes back to and the secrets that tie it to us.
pub struct Flow {
    pub provider: &'static str,
    /// Where the browser goes.
    pub url: String,
    back: Loopback,
}

impl Flow {
    /// A flow for `provider` against `api_url`, its loopback listening. `None`: an unknown
    /// provider, or no port to listen on.
    pub fn begin(api_url: &str, provider: &str) -> Option<Flow> {
        let (provider, _) = PROVIDERS.iter().find(|(p, _)| *p == provider)?;
        let back = Loopback::open()?;
        let (port, state, challenge) = (back.port, &back.state, back.challenge());
        let url = format!(
            "{api_url}/v1/oauth/{provider}/start?port={port}&state={state}&challenge={challenge}"
        );
        Some(Flow { provider, url, back })
    }

    /// The code the browser brings back with this flow's state.
    pub fn wait(&self, cancel: &AtomicBool, limit: Duration) -> Result<Zeroizing<String>, Code> {
        self.back.wait(cancel, limit, ["code", "error"], code_or_why)
    }

    pub(crate) fn verifier(&self) -> &Zeroizing<String> {
        &self.back.verifier
    }
}

/// What the server sent the browser back with: its code, or why there is none.
fn code_or_why([code, error]: [Back; 2]) -> Result<Zeroizing<String>, Code> {
    if let Some(e) = error {
        // A closed list; anything else the server might say one day reads as a failed sign-in.
        let known = [Code::Denied, Code::UnverifiedEmail, Code::ProviderFailed, Code::Expired];
        let c = Code::from_wire(&e);
        return Err(if known.contains(&c) { c } else { Code::ProviderFailed });
    }
    code.filter(|c| !c.is_empty() && c.len() <= 512).ok_or(Code::ProviderFailed)
}

/// 256 random bits, base64url: 43 characters.
fn random() -> Option<String> {
    let mut b = [0u8; 32];
    SystemRandom::new().fill(&mut b).ok()?;
    Some(URL_SAFE_NO_PAD.encode(b))
}

/// A parameter a browser came back with.
pub(crate) type Back = Option<Zeroizing<String>>;

/// The place on this computer a browser comes back to, for one sign-in, and the secrets that tie
/// it to us: the state it must bring, and the verifier of the challenge it was sent with.
pub(crate) struct Loopback {
    listener: TcpListener,
    pub(crate) port: u16,
    pub(crate) state: String,
    pub(crate) verifier: Zeroizing<String>,
}

impl Loopback {
    /// `None`: no port to listen on.
    pub(crate) fn open() -> Option<Loopback> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = listener.local_addr().ok()?.port();
        Some(Loopback { listener, port, state: random()?, verifier: Zeroizing::new(random()?) })
    }

    /// The verifier's S256.
    pub(crate) fn challenge(&self) -> String {
        let digest = ring::digest::digest(&ring::digest::SHA256, self.verifier.as_bytes());
        URL_SAFE_NO_PAD.encode(digest.as_ref())
    }

    /// Waits for the browser, and what `read` makes of the parameters `wanted` it brings. Anything
    /// else that reaches the port (another path, another state: a page probing localhost) is
    /// answered and ignored.
    pub(crate) fn wait<T, const N: usize>(
        &self,
        cancel: &AtomicBool,
        limit: Duration,
        wanted: [&str; N],
        read: impl Fn([Back; N]) -> Result<T, Code>,
    ) -> Result<T, Code> {
        let start = Instant::now();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(Code::Cancelled);
            }
            if start.elapsed() >= limit {
                return Err(Code::Expired);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) = self.answer(stream, wanted, &read) {
                        return outcome;
                    }
                }
                // Nothing yet (WouldBlock), or a client that hung up before it was taken (Windows
                // reports that on accept): look again shortly.
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Reads one request and answers it. `None`: not this sign-in's callback.
    fn answer<T, const N: usize>(
        &self,
        mut stream: TcpStream,
        wanted: [&str; N],
        read: &impl Fn([Back; N]) -> Result<T, Code>,
    ) -> Option<Result<T, Code>> {
        // An accepted socket keeps the listener's non-blocking mode on Windows.
        let _ = stream.set_nonblocking(false);
        // One deadline for the whole request: a client trickling bytes cannot hold the wait (and
        // with it Cancel and the time limit) any longer than this.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buf = vec![0u8; 16 * 1024];
        let mut got = 0;
        // Only the request line matters, but the whole head is read: an answer over unread bytes
        // resets the socket, and the browser shows an error instead of the page.
        while got < buf.len() && !buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
                break;
            }
            match stream.read(&mut buf[got..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        let head = String::from_utf8_lossy(&buf[..got]);
        let back = callback(head.lines().next().unwrap_or(""), &self.state, wanted);
        let outcome = back.map(|back| back.and_then(read));
        let (status, text) = match &outcome {
            // Not signed in yet: the app redeems the code after this (#654).
            Some(Ok(_)) => ("200 OK", "Go back to Trunkr to finish. You can close this tab."),
            Some(Err(_)) => ("200 OK", "Sign-in did not finish. Go back to Trunkr."),
            None => ("404 Not Found", "Nothing here."),
        };
        let body = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Trunkr</title>\
             <p style=\"font:15px system-ui;margin:3em;text-align:center\">{text}</p>"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        outcome
    }
}

/// The parameters `wanted` that a request line brings back, or `None` when it is not this sign-in's
/// callback (another path, no, another or a second state). One that comes twice says two things: the
/// sign-in has failed.
fn callback<const N: usize>(
    line: &str,
    state: &str,
    wanted: [&str; N],
) -> Option<Result<[Back; N], Code>> {
    let target = line.strip_prefix("GET ")?.split(' ').next()?;
    let query = target.strip_prefix("/callback?")?;
    let mut back = [const { None }; N];
    let (mut own, mut twice) = (None, false);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let slot = match wanted.iter().position(|name| *name == k) {
            Some(at) => &mut back[at],
            None if k == "state" => &mut own,
            None => continue,
        };
        let double = slot.replace(Zeroizing::new(percent_decode(v)?)).is_some();
        if double && k == "state" {
            return None;
        }
        twice |= double;
    }
    if !own.is_some_and(|own| same(&own, state)) {
        return None;
    }
    Some(if twice { Err(Code::ProviderFailed) } else { Ok(back) })
}

/// Whether both are the same, in a time that does not tell how much of them is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |rest, (a, b)| rest | (a ^ b)) == 0
}

/// `%XX` and `+` of a query value; `None` when it is not valid UTF-8 or a `%` is malformed.
fn percent_decode(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A browser's GET to the loopback, for tests: the whole answer.
#[cfg(test)]
pub(crate) fn browser_get(port: u16, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

#[cfg(test)]
impl Flow {
    /// The browser coming back to this flow with `query` and its state, from another thread.
    pub(crate) fn come_back(&self, query: &str) -> std::thread::JoinHandle<String> {
        self.back.come_back(query)
    }
}

#[cfg(test)]
impl Loopback {
    /// [`Flow::come_back`].
    pub(crate) fn come_back(&self, query: &str) -> std::thread::JoinHandle<String> {
        let port = self.port;
        let path = format!("/callback?{query}&state={}", self.state);
        std::thread::spawn(move || browser_get(port, &path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const S: &str = "state-0123456789";

    fn callback(line: &str, state: &str) -> Option<Result<Zeroizing<String>, Code>> {
        let back = super::callback(line, state, ["code", "error"]);
        back.map(|back| back.and_then(code_or_why))
    }

    fn ok(line: &str) -> Option<String> {
        callback(line, S).and_then(|r| r.ok()).map(|c| c.to_string())
    }

    #[test]
    fn reads_the_code_only_with_this_flows_state() {
        assert_eq!(
            ok(&format!("GET /callback?code=abc_-1&state={S} HTTP/1.1")),
            Some("abc_-1".into())
        );
        assert_eq!(ok(&format!("GET /callback?state={S}&code=a%2Bb HTTP/1.1")), Some("a+b".into()));
        assert!(callback("GET /callback?code=abc&state=other HTTP/1.1", S).is_none());
        assert!(callback("GET /callback?code=abc HTTP/1.1", S).is_none());
        let two = format!("GET /callback?code=abc&state={S}&state={S} HTTP/1.1");
        assert!(callback(&two, S).is_none(), "whose is it?");
        assert!(callback(&format!("GET /favicon.ico?state={S} HTTP/1.1"), S).is_none());
        assert!(callback(&format!("POST /callback?code=abc&state={S} HTTP/1.1"), S).is_none());
        assert!(callback(&format!("GET /callback?code=%zz&state={S} HTTP/1.1"), S).is_none());
    }

    #[test]
    fn says_why_no_code_came() {
        let err = |e: &str| callback(&format!("GET /callback?error={e}&state={S} HTTP/1.1"), S);
        assert_eq!(err("denied").unwrap().err(), Some(Code::Denied));
        assert_eq!(err("unverified-email").unwrap().err(), Some(Code::UnverifiedEmail));
        assert_eq!(err("expired").unwrap().err(), Some(Code::Expired));
        assert_eq!(err("invalid-credentials").unwrap().err(), Some(Code::ProviderFailed));
        let twice = callback(&format!("GET /callback?code=a&code=b&state={S} HTTP/1.1"), S);
        assert_eq!(twice.unwrap().err(), Some(Code::ProviderFailed));
        let empty = callback(&format!("GET /callback?code=&state={S} HTTP/1.1"), S);
        assert_eq!(empty.unwrap().err(), Some(Code::ProviderFailed));
    }

    #[test]
    fn a_flow_names_its_port_state_and_the_s256_of_its_verifier() {
        let f = Flow::begin("https://api.test", "github").unwrap();
        assert!(Flow::begin("https://api.test", "evil").is_none());
        let port = f.back.port;
        let digest = ring::digest::digest(&ring::digest::SHA256, f.verifier().as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest.as_ref());
        assert_eq!(
            f.url,
            format!(
                "https://api.test/v1/oauth/github/start?port={port}&state={}&challenge={challenge}",
                f.back.state
            )
        );
        assert_eq!((f.back.state.len(), f.verifier().len(), challenge.len()), (43, 43, 43));
        assert_eq!(provider_name(f.provider), Some("GitHub"));
    }

    #[test]
    fn waits_past_strangers_for_its_own_callback() {
        let f = Arc::new(Flow::begin("https://api.test", "google").unwrap());
        let port = f.back.port;
        let state = f.back.state.clone();
        let waiter = {
            let f = f.clone();
            std::thread::spawn(move || f.wait(&AtomicBool::new(false), Duration::from_secs(20)))
        };
        assert!(browser_get(port, "/callback?code=x&state=wrong").starts_with("HTTP/1.1 404"));
        let page = browser_get(port, &format!("/callback?code=the-code&state={state}"));
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        // #654: the app has not redeemed the code yet, so the tab claims no sign-in.
        assert!(page.contains("Go back to Trunkr") && !page.contains("Signed in"), "{page}");
        assert_eq!(waiter.join().unwrap().unwrap().as_str(), "the-code");
    }

    #[test]
    fn a_client_that_trickles_cannot_hold_the_wait() {
        let f = Arc::new(Flow::begin("https://api.test", "google").unwrap());
        let port = f.back.port;
        let cancel = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (f, cancel) = (f.clone(), cancel.clone());
            std::thread::spawn(move || f.wait(&cancel, Duration::from_secs(20)))
        };
        // A byte every 300 ms for up to 10 s: each read is quick, the request never ends. The
        // answer gives up at its own deadline all the same.
        let trickle = std::thread::spawn(move || {
            let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
            for _ in 0..33 {
                if slow.write_all(b"G").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        std::thread::sleep(Duration::from_millis(200));
        cancel.store(true, Ordering::SeqCst);
        let started = Instant::now();
        assert_eq!(waiter.join().unwrap().err(), Some(Code::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        trickle.join().unwrap();
    }

    #[test]
    fn stops_when_cancelled_or_out_of_time() {
        let f = Flow::begin("https://api.test", "google").unwrap();
        assert_eq!(f.wait(&AtomicBool::new(true), WAIT).err(), Some(Code::Cancelled));
        assert_eq!(f.wait(&AtomicBool::new(false), Duration::ZERO).err(), Some(Code::Expired));
    }
}
