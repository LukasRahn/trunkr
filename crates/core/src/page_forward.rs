//! The page of a program on a server, opened here: its `localhost` is the server's, so it goes
//! through a port forward made for it alone. The address comes from the server's own output.

use url::{Host, Url};

use crate::browser_pane::is_here;
use crate::port_forward::{Kind, PortForward};
use crate::ssh::SshRef;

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

/// Whether `url` is a page behind `port` of this computer.
pub fn is_behind(url: &str, port: u16) -> bool {
    is_here(url) && Url::parse(url).is_ok_and(|u| u.port_or_known_default() == Some(port))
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
}
