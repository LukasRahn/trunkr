//! The page of a program on a server, opened here: its `localhost` is the server's, so it goes
//! through a port forward made for it alone. The address comes from the server's own output.

use serde_json::{Value, json};
use url::{Host, Url};

use crate::browser_pane::is_here;
use crate::port_forward::{Kind, PortForward, names_itself, parse_target};
use crate::ssh::SshRef;

/// The program on a server that a browser pane's page is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnServer {
    pub ssh: SshRef,
    /// Host and port there, as ssh takes them.
    pub to: (String, u16),
    /// Where the forward to it listens on this computer, or did last.
    pub here: u16,
}

impl OnServer {
    /// A browser leaf's `server` as it comes from disk or another device: untrusted.
    pub fn parse(raw: &Value) -> Option<OnServer> {
        let ssh = SshRef::from_json(raw.get("ssh")?)?;
        let port = |key: &str| {
            let port = u16::try_from(raw.get(key)?.as_u64()?).ok();
            port.filter(|port| *port != 0)
        };
        let (host, there) = (raw.get("host")?.as_str()?, port("port")?);
        parse_target(&format!("{host}:{there}"))?;
        Some(OnServer { ssh, to: (host.to_owned(), there), here: port("here")? })
    }

    /// What [`Self::parse`] reads.
    pub fn to_json(&self) -> Value {
        let (host, port) = &self.to;
        json!({"ssh": self.ssh.to_json(), "host": host, "port": port, "here": self.here})
    }

    /// Whether `url` is a page of it, as this computer names it.
    pub fn has(&self, url: &str) -> bool {
        is_behind(url, self.here)
    }

    /// Whether both are the same program, wherever their forwards listen here.
    pub fn is(&self, other: &OnServer) -> bool {
        self.ssh == other.ssh && leads_to(&self.to, &other.to)
    }

    /// Its address there.
    pub fn place(&self) -> String {
        format!("{}:{}", self.to.0, self.to.1)
    }
}

/// Whether a server calls both by one address: it has several names for itself.
pub fn leads_to(a: &(String, u16), b: &(String, u16)) -> bool {
    let name = |host: &str| (!names_itself(host)).then(|| host.to_ascii_lowercase());
    a.1 == b.1 && name(&a.0) == name(&b.0)
}

/// Where on the server the page is that `url` names there, as ssh takes it (host and port); `None`
/// for an address that is not the server's own.
pub fn there(url: &str) -> Option<(String, u16)> {
    let u = Url::parse(url).ok().filter(|_| is_here(url))?;
    let host = match u.host()? {
        Host::Ipv4(ip) if ip.is_loopback() => ip.to_string(),
        Host::Ipv6(ip) if ip.is_loopback() => format!("[{ip}]"),
        // Every address of the server, or a name of its own.
        _ => "localhost".to_owned(),
    };
    Some((host, u.port_or_known_default()?))
}

/// The same page through a forward that listens on `port` here, on both loopbacks.
pub fn here(url: &str, port: u16) -> Option<String> {
    let mut u = Url::parse(url).ok()?;
    let as_named = match u.host()? {
        Host::Domain(_) => true,
        Host::Ipv4(ip) => ip.octets() == [127, 0, 0, 1],
        Host::Ipv6(_) => false,
    };
    if !as_named {
        u.set_host(Some("localhost")).ok()?;
    }
    u.set_port(Some(port)).ok()?;
    Some(u.into())
}

/// The forward for such a page: from `port` here to `there` on the server `ssh`.
pub fn forward((host, there): (String, u16), ssh: SshRef, port: u16) -> PortForward {
    let name = format!("localhost:{there}");
    let (host, host_port) = (Some(host), Some(there));
    PortForward { id: "page".into(), name, kind: Kind::Local, port, host, host_port, ssh }
}

/// The port of this computer that `url` is a page behind; `None` for one of anywhere else.
pub fn port_of(url: &str) -> Option<u16> {
    Url::parse(url).ok().filter(|_| is_here(url))?.port_or_known_default()
}

/// Whether `url` is a page behind `port` of this computer.
pub fn is_behind(url: &str, port: u16) -> bool {
    port_of(url) == Some(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_own_page_goes_through_a_port_here() {
        let page = |url: &str, port| (there(url), here(url, port).unwrap());
        let at = |host: &str, port| Some((host.to_owned(), port));
        for (url, port, to, shows) in [
            (
                "http://localhost:5173/a?b=1#c",
                5173,
                at("localhost", 5173),
                "http://localhost:5173/a?b=1#c",
            ),
            ("http://localhost:5173/", 50123, at("localhost", 5173), "http://localhost:50123/"),
            ("http://0.0.0.0:8000/", 8000, at("localhost", 8000), "http://localhost:8000/"),
            ("http://127.0.0.1:3000/x", 3000, at("127.0.0.1", 3000), "http://127.0.0.1:3000/x"),
            ("http://[::1]:3000/", 3001, at("[::1]", 3000), "http://localhost:3001/"),
            ("https://app.localhost/", 9443, at("localhost", 443), "https://app.localhost:9443/"),
        ] {
            assert_eq!(page(url, port), (to, shows.to_owned()), "{url}");
        }
        assert_eq!(there("https://example.com:5173/"), None);
        assert_eq!(there("http://192.168.0.4:5173/"), None, "the server's network, not its own");
    }

    #[test]
    fn a_page_is_known_by_its_port_here() {
        assert!(is_behind("http://localhost:5173/a", 5173) && is_behind("http://127.0.0.1/", 80));
        assert!(!is_behind("http://localhost:5174/", 5173));
        assert!(!is_behind("https://example.com:5173/", 5173) && !is_behind("", 80));
    }

    #[test]
    fn a_servers_program_is_kept_and_known_again() {
        let ssh = SshRef::Profile { id: "box".into() };
        let on = OnServer { ssh, to: ("localhost".into(), 5173), here: 50123 };
        assert_eq!(OnServer::parse(&on.to_json()), Some(on.clone()));
        assert!(on.has("http://localhost:50123/a") && !on.has("http://localhost:5173/a"));
        let named = |host: &str, here| OnServer { to: (host.into(), 5173), here, ..on.clone() };
        assert!(on.is(&named("127.0.0.1", 5173)), "by another of its names");
        assert!(!on.is(&named("10.0.0.5", 50123)));
        let ssh = SshRef::Profile { id: "other".into() };
        assert!(!on.is(&OnServer { ssh, ..on.clone() }));
        // From another device: nothing ssh would read as more than a host.
        for (key, value) in [("host", json!("-oX")), ("port", json!(0)), ("here", json!("80"))] {
            let mut raw = on.to_json();
            raw[key] = value;
            assert_eq!(OnServer::parse(&raw), None, "{key}");
        }
    }
}
