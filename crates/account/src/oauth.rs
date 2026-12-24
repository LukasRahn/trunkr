//! Sign-in through Google, GitHub, Discord, Microsoft or Apple (#544, #648), the app's half. The
//! app never talks to a provider: the browser goes to the server's `/v1/oauth/<id>/start` with this
//! flow's loopback port, a random state and a PKCE challenge, and the server sends it back to
//! `http://127.0.0.1:<port>/callback` with a one-time code, or why there is none. Only this flow
//! holds the verifier that redeems the code ([`crate::AuthManager::oauth_sign_in`]), so the code in
//! the browser's history is worth nothing to anyone else.

use crate::contract::Code;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use manifold_secrets::Zeroizing;
use ring::rand::{SecureRandom, SystemRandom};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    listener: TcpListener,
    state: String,
    pub(crate) verifier: Zeroizing<String>,
}

/// 256 random bits, base64url: 43 characters.
fn random() -> Option<String> {
    let mut b = [0u8; 32];
    SystemRandom::new().fill(&mut b).ok()?;
    Some(URL_SAFE_NO_PAD.encode(b))
}

impl Flow {
    /// A flow for `provider` against `api_url`, its loopback listening. `None`: an unknown
    /// provider, or no port to listen on.
    pub fn begin(api_url: &str, provider: &str) -> Option<Flow> {
        let (provider, _) = PROVIDERS.iter().find(|(p, _)| *p == provider)?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = listener.local_addr().ok()?.port();
        let state = random()?;
        let verifier = Zeroizing::new(random()?);
        let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest.as_ref());
        let url = format!(
            "{api_url}/v1/oauth/{provider}/start?port={port}&state={state}&challenge={challenge}"
        );
        Some(Flow { provider, url, listener, state, verifier })
    }

    /// The code the browser brings back with this flow's state. Anything else that reaches the
    /// port (another path, another state: a page probing localhost) is answered and ignored.
    pub fn wait(&self, cancel: &AtomicBool, limit: Duration) -> Result<Zeroizing<String>, Code> {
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
                    if let Some(outcome) = self.answer(stream) {
                        return outcome;
                    }
                }
                // Nothing yet (WouldBlock), or a client that hung up before it was taken (Windows
                // reports that on accept): look again shortly.
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Reads one request and answers it. `None`: not this flow's callback.
    fn answer(&self, mut stream: TcpStream) -> Option<Result<Zeroizing<String>, Code>> {
        // An accepted socket keeps the listener's non-blocking mode on Windows.
        let _ = stream.set_nonblocking(false);
        // One deadline for the whole request: a client trickling bytes cannot hold the wait (and
        // with it Cancel and the time limit) any longer than this.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buf = [0u8; 4096];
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
        let outcome = callback(head.lines().next().unwrap_or(""), &self.state);
        let (status, text) = match &outcome {
            // Not signed in yet: the app redeems the code after this (#654).
            Some(Ok(_)) => ("200 OK", "Go back to Manifold to finish. You can close this tab."),
            Some(Err(_)) => ("200 OK", "Sign-in did not finish. Go back to Manifold."),
            None => ("404 Not Found", "Nothing here."),
        };
        let body = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Manifold</title>\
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

/// What a request line tells this flow: the code, why there is none, or `None` when it is not
/// this flow's callback (another path, no or another state).
pub(crate) fn callback(line: &str, state: &str) -> Option<Result<Zeroizing<String>, Code>> {
    let target = line.strip_prefix("GET ")?.split(' ').next()?;
    let query = target.strip_prefix("/callback?")?;
    let (mut code, mut error, mut got_state) = (None, None, None);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let slot = match k {
            "code" => &mut code,
            "error" => &mut error,
            "state" => &mut got_state,
            _ => continue,
        };
        *slot = Some(percent_decode(v)?);
    }
    if got_state.as_deref() != Some(state) {
        return None;
    }
    if let Some(e) = error {
        // A closed list; anything else the server might say one day reads as a failed sign-in.
        let known = [Code::Denied, Code::UnverifiedEmail, Code::ProviderFailed, Code::Expired];
        let c = Code::from_wire(&e);
        return Some(Err(if known.contains(&c) { c } else { Code::ProviderFailed }));
    }
    match code {
        Some(c) if !c.is_empty() && c.len() <= 512 => Some(Ok(Zeroizing::new(c))),
        _ => Some(Err(Code::ProviderFailed)),
    }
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
        let port = self.listener.local_addr().unwrap().port();
        let path = format!("/callback?{query}&state={}", self.state);
        std::thread::spawn(move || browser_get(port, &path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const S: &str = "state-0123456789";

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
        let empty = callback(&format!("GET /callback?code=&state={S} HTTP/1.1"), S);
        assert_eq!(empty.unwrap().err(), Some(Code::ProviderFailed));
    }

    #[test]
    fn a_flow_names_its_port_state_and_the_s256_of_its_verifier() {
        let f = Flow::begin("https://api.test", "github").unwrap();
        assert!(Flow::begin("https://api.test", "evil").is_none());
        let port = f.listener.local_addr().unwrap().port();
        let digest = ring::digest::digest(&ring::digest::SHA256, f.verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest.as_ref());
        assert_eq!(
            f.url,
            format!(
                "https://api.test/v1/oauth/github/start?port={port}&state={}&challenge={challenge}",
                f.state
            )
        );
        assert_eq!((f.state.len(), f.verifier.len(), challenge.len()), (43, 43, 43));
        assert_eq!(provider_name(f.provider), Some("GitHub"));
    }

    #[test]
    fn waits_past_strangers_for_its_own_callback() {
        let f = Arc::new(Flow::begin("https://api.test", "google").unwrap());
        let port = f.listener.local_addr().unwrap().port();
        let state = f.state.clone();
        let waiter = {
            let f = f.clone();
            std::thread::spawn(move || f.wait(&AtomicBool::new(false), Duration::from_secs(20)))
        };
        assert!(browser_get(port, "/callback?code=x&state=wrong").starts_with("HTTP/1.1 404"));
        let page = browser_get(port, &format!("/callback?code=the-code&state={state}"));
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        // #654: the app has not redeemed the code yet, so the tab claims no sign-in.
        assert!(page.contains("Go back to Manifold") && !page.contains("Signed in"), "{page}");
        assert_eq!(waiter.join().unwrap().unwrap().as_str(), "the-code");
    }

    #[test]
    fn a_client_that_trickles_cannot_hold_the_wait() {
        let f = Arc::new(Flow::begin("https://api.test", "google").unwrap());
        let port = f.listener.local_addr().unwrap().port();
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
