//! The browser pane: a pane that shows a web page instead of a terminal. This is its pure half:
//! what a typed text means ([`address`]), where a page may go ([`top_move`], [`frame_allowed`],
//! [`request_allowed`]), what of an address is kept ([`stored_url`]), what a failed load says
//! ([`error_text`]), and the responsive preview's math.
//!
//! Every http(s) site loads. What must hold besides, each pinned in the tests:
//! - **No page reaches inward.** A host is on this computer, on the local network or public
//!   ([`Reach`]). A page never loads, frames or asks anything nearer to this computer than itself:
//!   a public page gets nothing of a dev server, an agent's tool or a router. A visit of the top
//!   frame goes inward only where the user typed the address or has been in this pane already,
//!   so a sign-in that began at `localhost:5173` comes back to it.
//! - The host is judged AFTER the WHATWG URL parser has made it canonical, never on the raw text:
//!   `http://127.1`, `http://2130706433` and `http://0x7f.0.0.1` all ARE 127.0.0.1, and
//!   `http://127.0.0.1@evil.com` is evil.com (its "127.0.0.1" is a user name).
//! - A user name or password in an address is refused: an address that carries one is exactly the
//!   kind whose host a reader misjudges.
//! - A server's page that comes through a port forward has an address of this computer and is none
//!   of its pages ([`Zone::Server`]): it reaches inward as little as a public one, but for what
//!   leads to that server.
//! - A local HTML file (#691) is a zone of its own ([`Zone::File`]): typed as a path or a `file:`
//!   address ([`file_input`]), it is served from its folder by Trunkr on loopback
//!   ([`crate::page_files`]), and its top frame never leaves that folder's address. No `file:`
//!   address ever loads in the pane itself, in any zone or frame.
//!
//! Known limits: only names are judged here, so a public name that resolves to a private address
//! passes, and on Windows a WebSocket, WebRTC and a host of one label (`http://nas/`) do not go
//! through the filter for requests. There the engine's own rule for the local network holds them,
//! which the page switches on. It takes a server's page for one of this computer, as its address is:
//! a WebSocket of such a page reaches another port here on Windows. A click on a link with `download`
//! still sends its one request inward; what it would fetch is not kept, and the page learns nothing
//! of the answer.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::home::{path_key, same_path};
use crate::layout::{PaneId, Rect};
use crate::page_forward::{OnServer, port_of};
use crate::ssh::SshRef;
use crate::tree::Node;

/// How many pages are loaded at once, across every tab. A pane beyond it still opens: the page
/// hidden longest goes to sleep for it ([`sleeps`]).
pub const MAX_LIVE_PAGES: usize = 8;

/// A pane whose page is loaded, as [`sleeps`] looks at it.
#[derive(Clone, Copy, Debug)]
pub struct LivePage {
    pub pane: PaneId,
    /// Since when its page is off the screen; `None` while the page is on it.
    pub hidden: Option<Instant>,
    /// It does something that would end with it: it plays sound, downloads, has a pop-up or a
    /// question open, or an agent's running tool call reads it.
    pub busy: bool,
}

/// The pane whose page goes to sleep before one more is loaded: the one hidden longest that does
/// nothing. `None` while there is room, and where every page is on screen or busy: then there is
/// one more than [`MAX_LIVE_PAGES`].
pub fn sleeps(pages: &[LivePage]) -> Option<PaneId> {
    if pages.len() < MAX_LIVE_PAGES {
        return None;
    }
    let idle = pages.iter().filter(|page| !page.busy);
    let hidden = idle.filter_map(|page| Some((page.hidden?, page.pane)));
    hidden.min_by_key(|(since, _)| *since).map(|(_, pane)| pane)
}

/// Whether a leaf is a browser pane: it carries `browser` (any value but `null`). Such a leaf never
/// gets a shell, in any build.
pub fn is_browser_leaf(leaf: &Node) -> bool {
    leaf.get("browser").is_some_and(|b| !b.is_null())
}

/// Whether a leaf gets no shell: a browser or a block's pane (#940).
pub fn needs_no_shell(leaf: &Node) -> bool {
    is_browser_leaf(leaf) || crate::window_layout::is_block_leaf(leaf)
}

/// Why an address was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Empty,
    Invalid,
    Scheme,
    Credentials,
    /// A file that is no `.html` or `.htm` (#691).
    NotHtml,
    /// No such file, a folder, or a path of another device's kind.
    NoFile,
    /// A share, a relative path or one with `..` or invisible characters.
    NotLocalFile,
    /// A file right in the home folder, Downloads, Desktop or Documents, a folder above one or a
    /// drive's root: its page would read the whole profile, or every download.
    WideFolder,
}

impl Refusal {
    /// The one line a refusal shows.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Empty => "Enter an address",
            Refusal::Invalid => "Not an address",
            Refusal::Scheme => "Only http and https",
            Refusal::Credentials => "No user or password in the address",
            Refusal::NotHtml => "Only .html and .htm files",
            Refusal::NoFile => "File not found",
            Refusal::NotLocalFile => concat!("Only a file on ", crate::here!()),
            Refusal::WideFolder => "Put it in a folder of its own",
        }
    }
}

/// Where a page's top frame may be: anywhere on the web, or in one local file's folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Web,
    /// One local HTML file's folder, as Trunkr serves it on loopback `port` under `token`
    /// ([`crate::page_files`], #691): the top frame stays below `/<token>/`.
    File { port: u16, token: u128 },
    /// The web for a page of a server's that comes through a port forward: what answers at these
    /// ports of this computer is that server's, not this computer's ([`Zone::server`]).
    Server { ports: [u16; SERVER_PORTS] },
}

/// How many forwards to one server a page may ask through.
const SERVER_PORTS: usize = 8;

impl Zone {
    /// The zone of a page behind the first of `ports`; the others lead to the same server.
    pub fn server(ports: impl IntoIterator<Item = u16>) -> Zone {
        let mut all = [0; SERVER_PORTS];
        all.iter_mut().zip(ports).for_each(|(place, port)| *place = port);
        Zone::Server { ports: all }
    }

    /// The ports here that lead to its server; none in any other zone.
    pub fn servers_ports(self) -> impl Iterator<Item = u16> {
        let ports = if let Zone::Server { ports } = self { ports } else { [0; SERVER_PORTS] };
        ports.into_iter().filter(|port| *port != 0)
    }

    /// Whether `url` is the server's whose page this zone is for.
    fn is_servers(self, url: &str) -> bool {
        port_of(url).is_some_and(|port| self.servers_ports().any(|own| own == port))
    }

    /// Where a file zone's pages are: `http://127.0.0.1:<port>/<token>/`.
    pub fn file_base(self) -> Option<String> {
        match self {
            Zone::File { port, token } => Some(format!("http://127.0.0.1:{port}/{token:032x}/")),
            Zone::Web | Zone::Server { .. } => None,
        }
    }
}

/// The profile a page lives in: its cookies, logins and storage.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Store {
    /// The one every page shares, so a login is made once. A local app is in it too, as in any
    /// browser: it and the provider it signs in with must share it.
    Shared,
    /// A project's own, by the project's folder ([`Store::project`]).
    Project(String),
    /// That of a server's pages that come through a port forward, by the server ([`Store::server`]):
    /// cookies do not tell the ports of this computer apart, so it would get those of every local app.
    Server(String),
    /// A file page's, by the pane's slot: empty at every start, and nothing of it is kept.
    Private(usize),
    /// That of a page the app takes a picture of, which nobody clicked for: nothing of it is kept,
    /// and it has no network.
    Shut,
}

impl Store {
    /// The store the page of `url` lives in, in the pane on `slot`; `own` is the pane's project,
    /// where that one keeps its data apart ([`has_own_data`]).
    pub fn of(url: &str, slot: usize, own: Option<&str>) -> Store {
        match own {
            _ if file_page_url(url).is_some() => Store::Private(slot),
            Some(folder) => Store::project(folder, cfg!(windows)),
            None => Store::Shared,
        }
    }

    /// The store of the project in `folder`: one for every spelling of it ([`same_path`]).
    fn project(folder: &str, windows: bool) -> Store {
        Store::Project(path_key(folder, windows))
    }

    /// The store of the pages of `server`.
    pub fn server(server: &SshRef) -> Store {
        Store::Server(server.to_json().to_string())
    }

    /// Whether what a page leaves in it stays for the next start.
    pub fn is_kept(&self) -> bool {
        !matches!(self, Store::Private(_) | Store::Shut)
    }

    /// The name of its WebView2 profile.
    pub fn windows_profile(&self) -> String {
        match self {
            // The name the feeds' logins were kept under, so nobody is signed out.
            Store::Shared => "browser-feeds".into(),
            Store::Project(folder) => project_name(folder),
            Store::Server(server) => server_name(server),
            Store::Private(slot) => format!("browser-pane-{slot}"),
            Store::Shut => "pictures".into(),
        }
    }

    /// The file with its WebKit store's id, on macOS; `None` for one that is not persistent.
    pub fn mac_id_file(&self) -> Option<String> {
        match self {
            Store::Shared => Some("feed-store-id".into()),
            Store::Project(folder) => Some(format!("{}-id", project_name(folder))),
            Store::Server(server) => Some(format!("{}-id", server_name(server))),
            Store::Private(_) | Store::Shut => None,
        }
    }

    /// Its folder below the pages' folder, on Linux; `None` for one that is not persistent.
    pub fn linux_folder(&self) -> Option<String> {
        match self {
            Store::Shared => Some("feeds".into()),
            Store::Project(folder) => Some(project_name(folder)),
            Store::Server(server) => Some(server_name(server)),
            Store::Private(_) | Store::Shut => None,
        }
    }
}

/// `project-<16 hex>`: the folder itself never becomes a file's or a profile's name.
fn project_name(folder: &str) -> String {
    hashed("project-", folder)
}

/// `server-<16 hex>`, as [`project_name`].
fn server_name(server: &str) -> String {
    hashed("server-", server)
}

fn hashed(kind: &str, text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash[..8].iter().fold(kind.to_owned(), |name, b| format!("{name}{b:02x}"))
}

/// The folders of the projects whose pages keep their data apart, `["/work/shop"]`: this device's,
/// as the data is.
pub const OWN_DATA_KEY: &str = "browserOwnData";

fn own_data_folders(setting: Option<&Value>) -> impl Iterator<Item = &str> {
    setting.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

/// Whether the project in `folder` keeps its data apart, by the setting [`OWN_DATA_KEY`].
pub fn has_own_data(setting: Option<&Value>, folder: &str, windows: bool) -> bool {
    own_data_folders(setting).any(|own| same_path(own, folder, windows))
}

/// The setting [`OWN_DATA_KEY`] with the project in `folder` in it or not.
pub fn with_own_data(setting: Option<&Value>, folder: &str, on: bool, windows: bool) -> Value {
    let others = own_data_folders(setting).filter(|own| !same_path(own, folder, windows));
    others.chain(on.then_some(folder)).collect()
}

/// Whether a host, as the URL parser gives it (lower case, IPv4 as four decimal octets, IPv6
/// compressed in brackets), is one of the spellings a dev server prints: `localhost`,
/// `127.0.0.0/8`, `[::1]`. [`reach`] knows every other spelling of this computer.
pub fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "[::1]" {
        return true;
    }
    let Some(rest) = host.strip_prefix("127.") else { return false };
    let octet = |o: &str| (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit());
    let octets: Vec<&str> = rest.split('.').collect();
    octets.len() == 3 && octets.into_iter().all(octet)
}

/// The short-video sites: their page stops when the tab's last agent finishes. Each with its
/// subdomains, over https only.
const FEED_SITES: [&str; 4] = ["youtube.com", "youtu.be", "tiktok.com", "instagram.com"];

/// The dev servers the start page looks for (#299): a port and what usually listens on it.
pub const DEV_PORTS: [(u16, &str); 5] =
    [(3000, "Next.js"), (5173, "Vite"), (4200, "Angular"), (8000, "Django"), (8080, "Webpack")];

/// The address of the dev server on `port`.
pub fn dev_url(port: u16) -> String {
    format!("http://localhost:{port}/")
}

/// What usually listens on `port`; empty for a port not in [`DEV_PORTS`].
pub fn dev_name(port: u16) -> &'static str {
    DEV_PORTS.iter().find(|(p, _)| *p == port).map(|(_, name)| *name).unwrap_or_default()
}

/// The most ports [`printed_ports`] takes: each is asked every few seconds.
const PRINTED_MAX: usize = 8;

/// The ports of servers on this computer that `texts` (what the terminals show) name, a text's last
/// one first: a dev server says there where it listens. Only the number is taken, never the address.
pub fn printed_ports<T: AsRef<str>>(texts: impl IntoIterator<Item = T>) -> Vec<u16> {
    let mut ports = Vec::new();
    for text in texts {
        let lines = text.as_ref().lines().rev().filter(|line| line.contains("http://"));
        for url in lines.flat_map(crate::links::find_urls).map(|(_, url)| url) {
            let Ok(url) = Url::parse(&url) else { continue };
            let port = url.port().filter(|_| url.scheme() == "http" && reach(&url) == Reach::Here);
            ports.extend(port.filter(|port| !ports.contains(port)));
        }
    }
    ports.truncate(PRINTED_MAX);
    ports
}

/// The feeds the start page offers (#299), as a site's name and its address.
pub const FEEDS: [(&str, &str); 3] = [
    ("YouTube", "https://www.youtube.com/shorts"),
    ("TikTok", "https://www.tiktok.com/"),
    ("Instagram", "https://www.instagram.com/reels/"),
];

/// Whether a host, as the URL parser gives it, is one of [`FEED_SITES`] or a subdomain of one.
fn is_feed_host(host: &str) -> bool {
    FEED_SITES
        .iter()
        .any(|s| host == *s || host.strip_suffix(s).is_some_and(|sub| sub.ends_with('.')))
}

/// Whether an address is a feed's.
pub fn is_feed_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| u.host_str().is_some_and(is_feed_host))
}

/// claude.ai (#691): exactly this host, no subdomain, over https only.
const CLAUDE_HOST: &str = "claude.ai";

/// Whether an address is one claude.ai artifact's: `/public/artifacts/<id>` (published from a
/// chat), `/code/artifact/<id>` or `/artifact/<id>` (as Claude Code's Artifact tool names one).
/// All an agent's `open_url` opens there: never the user's chats, settings or list of artifacts
/// in the signed-in profile.
pub fn is_claude_artifact_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else { return false };
    if url.scheme() != "https" || url.host_str() != Some(CLAUDE_HOST) {
        return false;
    }
    let plain = |id: &str| {
        !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    match url.path().trim_matches('/').split('/').collect::<Vec<_>>().as_slice() {
        ["public", "artifacts", id] | ["code", "artifact", id] | ["artifact", id] => plain(id),
        _ => false,
    }
}

/// What every address that loads must be, for the address bar and the guards alike, so they never
/// disagree: http or https, with a host, without a user name or password.
fn judge(u: &Url) -> Result<String, Refusal> {
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(Refusal::Scheme);
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(Refusal::Invalid);
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(Refusal::Credentials);
    }
    Ok(u.as_str().to_owned())
}

/// Whether an address is on loopback, as [`is_loopback_host`] spells it.
pub fn is_local_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| u.host_str().is_some_and(is_loopback_host))
}

/// Whether an address is a page of this computer: on loopback in any spelling, or an HTML file
/// (#691).
pub fn is_local_page(raw: &str) -> bool {
    is_here(raw) || file_page_url(raw).is_some()
}

/// Whether an address is on this computer ([`Reach::Here`]).
pub fn is_here(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| reach(&u) == Reach::Here)
}

/// Where to ask whether something answers for the page at `raw`: both loopbacks for a name, the one
/// it says for an address. Empty for a page that is not of this computer.
pub fn here_addresses(raw: &str) -> Vec<SocketAddr> {
    let Some(u) = Url::parse(raw).ok().filter(|u| reach(u) == Reach::Here) else {
        return Vec::new();
    };
    let Some(port) = u.port_or_known_default() else { return Vec::new() };
    let hosts: Vec<IpAddr> = match u.host() {
        Some(Host::Ipv4(ip)) if ip.is_unspecified() => vec![Ipv4Addr::LOCALHOST.into()],
        Some(Host::Ipv6(ip)) if ip.is_unspecified() => vec![Ipv6Addr::LOCALHOST.into()],
        Some(Host::Ipv4(ip)) => vec![ip.into()],
        Some(Host::Ipv6(ip)) => vec![ip.into()],
        _ => vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()],
    };
    hosts.into_iter().map(|host| SocketAddr::new(host, port)).collect()
}

/// An ABSOLUTE URL a page may have: its canonical form, else `None`. Never adds a scheme.
pub fn allowed_url(raw: &str) -> Option<String> {
    judge(&Url::parse(raw).ok()?).ok()
}

/// How near a host is to this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    Public,
    /// The local network: a private address, or a name only such a network gives out.
    Network,
    /// This computer.
    Here,
}

/// Endings of names that only a local network gives out.
const NETWORK_NAMES: [&str; 4] = [".local", ".lan", ".internal", ".home.arpa"];

/// How near the host of `u` is, in every spelling some resolver takes: `localhost.`, any
/// `*.localhost` (Chromium sends them to 127.0.0.1), `0.0.0.0`, `[::]` and an IPv4 address inside
/// an IPv6 one. An address without a host is `Public`: nothing is inward of less.
pub fn reach(u: &Url) -> Reach {
    match u.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            if name == "localhost" || name.ends_with(".localhost") {
                Reach::Here
            } else if !name.contains('.') || NETWORK_NAMES.iter().any(|end| name.ends_with(end)) {
                Reach::Network
            } else {
                Reach::Public
            }
        }
        Some(Host::Ipv4(ip)) => reach_v4(ip),
        Some(Host::Ipv6(ip)) => reach_v6(ip),
        None => Reach::Public,
    }
}

fn reach_v4(ip: Ipv4Addr) -> Reach {
    let [a, b, ..] = ip.octets();
    if a == 127 || a == 0 {
        Reach::Here
    } else if ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b)) {
        Reach::Network
    } else {
        Reach::Public
    }
}

fn reach_v6(ip: Ipv6Addr) -> Reach {
    // `[::]` and `[::1]` read as 0.0.0.0 and 0.0.0.1 here.
    if let Some(v4) = ip.to_ipv4() {
        return reach_v4(v4);
    }
    let s = ip.segments();
    // The prefix a network without IPv4 translates such addresses with.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [a, b] = s[6].to_be_bytes();
        let [c, d] = s[7].to_be_bytes();
        return reach_v4(Ipv4Addr::new(a, b, c, d));
    }
    if s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80 { Reach::Network } else { Reach::Public }
}

fn reach_of(raw: &str) -> Reach {
    Url::parse(raw).map_or(Reach::Public, |u| reach(&u))
}

/// An address's origin, `http://localhost:5173`, when it is on this computer or its network: what
/// a pane remembers of where it has been ([`top_move`]'s `known`). `None` for a public one.
pub fn near_origin(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok().filter(|u| reach(u) != Reach::Public)?;
    Some(u.origin().ascii_serialization())
}

/// What becomes of a move of the page's top frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Go,
    /// Inward of the page it comes from: only with the user's word.
    Ask,
    /// Out of a file's folder: a page of its own, as if its address had been typed.
    Leave,
    /// Another scheme, which would hand off to a program of this computer.
    External,
    Refuse,
}

/// Schemes that never reach a program: what they name would run, or is a file or a folder, this
/// computer's or another's. Nor does a drive letter, which the parser reads as a scheme.
const NEVER_HANDED_OVER: [&str; 13] = [
    "file",
    "javascript",
    "data",
    "blob",
    "vbscript",
    "ms-msdt",
    "search-ms",
    "search",
    "ms-search",
    "shell",
    "res",
    "mk",
    "ms-officecmd",
];

/// Whether the page's top frame, now at `from`, may go to `to`. `from` is `None` when the user
/// typed or picked the address. `known`: the origins on this computer and its network this pane
/// has shown ([`near_origin`]). In a file's zone only what lies below its folder's address (the
/// parser has taken out every `..` by then).
pub fn top_move(zone: Zone, from: Option<&str>, to: &str, known: &HashSet<String>) -> Move {
    let Ok(u) = Url::parse(to) else { return Move::Refuse };
    let base = zone.file_base();
    let is_file = base.is_some();
    if base.is_some_and(|base| u.as_str().starts_with(&base)) {
        return Move::Go;
    }
    if u.scheme() == "about" {
        let first = !is_file && from.is_none() && u.as_str() == "about:blank";
        return if first { Move::Go } else { Move::Refuse };
    }
    match judge(&u) {
        Err(Refusal::Scheme)
            if !NEVER_HANDED_OVER.contains(&u.scheme()) && u.scheme().len() > 1 =>
        {
            Move::External
        }
        Err(_) => Move::Refuse,
        Ok(_) if is_file => Move::Leave,
        Ok(_) => {
            let inward = from.is_some_and(|from| !request_allowed(zone, from, to));
            let been = || near_origin(to).is_some_and(|origin| known.contains(&origin));
            if !inward || been() { Move::Go } else { Move::Ask }
        }
    }
}

/// The address another program of this computer may be handed after the user's yes, as the parser
/// writes it; `None` for what is no such address ([`Move::External`]).
pub fn external_url(raw: &str) -> Option<String> {
    let external = top_move(Zone::Web, None, raw, &HashSet::new()) == Move::External;
    Url::parse(raw).ok().filter(|_| external).map(String::from)
}

/// Whether a frame inside the page at `top` may load `to`: any http(s) page that is not inward of
/// the top page, and `about:blank`/`about:srcdoc`. No other scheme: `mailto:` or `ms-settings:`
/// would hand off to an OS program. A file's page counts as this computer's.
pub fn frame_allowed(zone: Zone, top: &str, to: &str) -> bool {
    if to == "about:blank" || to == "about:srcdoc" {
        return true;
    }
    let Ok(u) = Url::parse(to) else { return false };
    let web = u.scheme() == "http" || u.scheme() == "https";
    web && (zone.file_base().is_some() || request_allowed(zone, top, to))
}

/// Whether the page at `top` may ask `to` for anything (a picture, a script, a fetch): never
/// inward of itself. A server's page is nowhere near this computer, whatever its address says.
pub fn request_allowed(zone: Zone, top: &str, to: &str) -> bool {
    if zone.is_servers(top) {
        return zone.is_servers(to) || reach_of(to) == Reach::Public;
    }
    reach_of(to) <= reach_of(top)
}

/// What a page's wish for a new window becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewWindow {
    Tab {
        background: bool,
    },
    /// A real one, which can talk back to its opener.
    Popup,
    Blocked,
}

/// The path segments of an address that asks for a sign-in.
const SIGN_IN_PATHS: [&str; 5] = ["oauth", "oauth2", "authorize", "sso", "saml"];

/// What becomes of a page's wish to open `url` in a window called `name`. Without a click it is
/// blocked. A pop-up is only what needs one, as it hands its result back to its opener: a window
/// with a size, with a name of its own or without an address, and a sign-in. The rest is a tab,
/// behind the others with Ctrl (Cmd) or the middle button (`background`).
pub fn new_window(
    url: &str,
    name: &str,
    has_size: bool,
    clicked: bool,
    background: bool,
) -> NewWindow {
    let own_name = !name.is_empty() && !name.starts_with('_');
    if !clicked {
        NewWindow::Blocked
    } else if has_size || own_name || matches!(url, "" | "about:blank") || is_sign_in(url) {
        NewWindow::Popup
    } else {
        NewWindow::Tab { background }
    }
}

fn is_sign_in(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    let asks = |name: &str| u.query_pairs().any(|(key, _)| key == name);
    (asks("client_id") && asks("redirect_uri"))
        || u.path_segments().is_some_and(|mut parts| {
            parts.any(|part| SIGN_IN_PATHS.iter().any(|p| part.eq_ignore_ascii_case(p)))
        })
}

/// [`request_allowed`] as the rule list both WebKits compile, for every kind of request but a
/// document, which the guards of the top frame and of frames judge. With `framed` a document in a
/// frame is under it too: WebKitGTK does not tell a guard which frame goes somewhere. macOS does,
/// and an older one does not know the word. An address is matched as WebKit writes it, so
/// canonical. The language knows no `|`, no `{n}` and no `\d`.
///
/// It is a little wider than [`reach`] in what it blocks (every IPv6 address that begins as one
/// with an IPv4 address inside), never in what it lets through.
///
/// For a server's page it is another list beside that of [`Zone::Web`], for the pages behind the
/// ports of `zone` alone.
pub fn webkit_rules(framed: bool, zone: Zone) -> String {
    const HERE: [&str; 3] = [
        "([^/:@]*\\.)?localhost",
        "127\\.[0-9]+\\.[0-9]+\\.[0-9]+",
        "0\\.[0-9]+\\.[0-9]+\\.[0-9]+",
    ];
    const HERE_V6: [&str; 3] =
        ["\\[::\\]", "\\[::1\\]", "\\[::ffff:7f[0-9a-f][0-9a-f]:[0-9a-f]+\\]"];
    const INSIDE_V6: [&str; 2] = ["\\[::[0-9a-f:.]*\\]", "\\[64:ff9b::[0-9a-f:.]*\\]"];
    const NETWORK: [&str; 17] = [
        "10\\.[0-9]+\\.[0-9]+\\.[0-9]+",
        "172\\.1[6-9]\\.[0-9]+\\.[0-9]+",
        "172\\.2[0-9]\\.[0-9]+\\.[0-9]+",
        "172\\.3[01]\\.[0-9]+\\.[0-9]+",
        "192\\.168\\.[0-9]+\\.[0-9]+",
        "169\\.254\\.[0-9]+\\.[0-9]+",
        "100\\.6[4-9]\\.[0-9]+\\.[0-9]+",
        "100\\.[7-9][0-9]\\.[0-9]+\\.[0-9]+",
        "100\\.1[01][0-9]\\.[0-9]+\\.[0-9]+",
        "100\\.12[0-7]\\.[0-9]+\\.[0-9]+",
        "\\[f[cd][0-9a-f][0-9a-f]:[0-9a-f:.]*\\]",
        "\\[fe[89ab][0-9a-f]:[0-9a-f:.]*\\]",
        "[^/:@]*\\.local",
        "[^/:@]*\\.lan",
        "[^/:@]*\\.internal",
        "[^/:@]*\\.home\\.arpa",
        // One label.
        "[^/:@.\\[\\]]+",
    ];
    // Any scheme: a socket asks as `ws:`. A user name before the host changes nothing.
    let asked = |host: &&str| format!("^[a-z]+://([^/]*@)?{host}\\.?(:[0-9]*)?/");
    let page = |host: &&str| format!("^[a-z]+://{host}\\.?(:[0-9]*)?/");
    let here: Vec<String> = HERE.iter().chain(&HERE_V6).map(page).collect();
    let near: Vec<String> = here.iter().cloned().chain(NETWORK.iter().map(page)).collect();
    let block = |url: String, pages: &[String]| {
        json!({
            "trigger": {"url-filter": url, "unless-top-url": pages},
            "action": {"type": "block"},
        })
    };
    let to_here = HERE.iter().chain(&INSIDE_V6).map(|host| block(asked(host), &here));
    let to_network = NETWORK.iter().map(|host| block(asked(host), &near));
    let own: Vec<String> = zone.servers_ports().flat_map(|port| behind(port, &HERE)).collect();
    let mut rules: Vec<Value> = match own.is_empty() {
        true => to_here.chain(to_network).collect(),
        false => {
            let of_server = |url: &str, action: &str| {
                json!({
                    "trigger": {"url-filter": url, "if-top-url": own},
                    "action": {"type": action},
                })
            };
            let near = HERE.iter().chain(&INSIDE_V6).chain(&NETWORK).map(asked);
            let blocked = near.map(|url| of_server(&url, "block"));
            let servers = own.iter().map(|url| of_server(url, "ignore-previous-rules"));
            blocked.chain(servers).collect()
        }
    };
    let mut documents = json!({
        "trigger": {"url-filter": ".*", "resource-type": ["document"]},
        "action": {"type": "ignore-previous-rules"},
    });
    if framed {
        documents["trigger"]["load-context"] = json!(["top-frame"]);
    }
    rules.push(documents);
    Value::Array(rules).to_string()
}

/// What matches the addresses behind `port` of a host in `hosts`, as WebKit writes them: without
/// the port where the scheme says it.
fn behind(port: u16, hosts: &[&str]) -> Vec<String> {
    let schemes: &[&str] = match port {
        80 => &["http", "ws"],
        443 => &["https", "wss"],
        _ => &[],
    };
    let all = |host: &&str| {
        let bare = schemes.iter().map(|scheme| format!("^{scheme}://{host}\\.?/"));
        bare.chain([format!("^[a-z]+://{host}\\.?:{port}/")]).collect::<Vec<_>>()
    };
    hosts.iter().chain(&["\\[::1\\]"]).flat_map(all).collect()
}

/// "Has its own scheme": a letter, then letters, digits, `+`, `.` or `-`, a colon, and then NOT a
/// digit. `localhost:5173` is a host and a port, not the scheme `localhost:`.
fn has_scheme(text: &str) -> bool {
    let Some(colon) = text.find(':') else { return false };
    let (scheme, after) = (&text[..colon], &text[colon + 1..]);
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && !after.starts_with(|c: char| c.is_ascii_digit())
}

/// Whether `text` begins with `http://` or `https://`.
fn names_web_scheme(text: &str) -> bool {
    ["http://", "https://"]
        .iter()
        .any(|s| text.get(..s.len()).is_some_and(|start| start.eq_ignore_ascii_case(s)))
}

/// What a text typed into the address field means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Go {
    /// The address to load.
    Page(String),
    /// Words for the search engine.
    Search(String),
    /// An HTML file (#691), not looked at on the disk yet.
    File(PathBuf),
}

/// What the user typed into the address bar, or why it goes nowhere. An address gets its scheme:
/// `http://` on this computer, its network and an IP address, else `https://`; a typed `http://`
/// stays (but for a feed and claude.ai, which are https only). What is no address is a search.
pub fn address(text: &str) -> Result<Go, Refusal> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Refusal::Empty);
    }
    if let Some(file) = file_input(text) {
        return file.map(Go::File);
    }
    if names_web_scheme(text) {
        let mut url = Url::parse(text).map_err(|_| Refusal::Invalid)?;
        let https_only = |h: &str| is_feed_host(h) || h == CLAUDE_HOST;
        if url.scheme() == "http" && url.host_str().is_some_and(https_only) {
            let _ = url.set_scheme("https");
        }
        return judge(&url).map(Go::Page);
    }
    let search = || Ok(Go::Search(text.to_owned()));
    if text.contains(char::is_whitespace) {
        return search();
    }
    if has_scheme(text) {
        return Err(Refusal::Scheme);
    }
    if let Some((user, _)) = text.split('/').next().and_then(|start| start.rsplit_once('@')) {
        // `user:1234@host`: a password never goes to a search engine.
        return if user.contains(':') { Err(Refusal::Credentials) } else { search() };
    }
    let Ok(mut url) = Url::parse(&format!("http://{text}")) else { return search() };
    let end = text.find(['/', '\\', '?', '#']).unwrap_or(text.len());
    let (typed, after) = text.split_at(end);
    // An IPv6 address holds colons of its own.
    let typed_host = match typed.rfind(']') {
        Some(end) => &typed[..=end],
        None => typed.split(':').next().unwrap_or_default(),
    };
    let page = match url.host() {
        // The parser reads `2.5` as 2.0.0.5 and `1/2` as 0.0.0.1/2.
        Some(Host::Ipv4(ip)) => ip.to_string() == typed_host,
        Some(Host::Ipv6(_)) => true,
        Some(Host::Domain(name)) => {
            let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
            let whole = labels.iter().all(|label| !label.is_empty());
            let said = typed.contains(':') || after.starts_with('/');
            whole && (labels.len() > 1 || labels[0] == "localhost" || said)
        }
        None => false,
    };
    if !page {
        return search();
    }
    // The parser drops a typed `:80`, which says http.
    let named = matches!(url.host(), Some(Host::Domain(_))) && !typed.ends_with(":80");
    if named && reach(&url) == Reach::Public {
        let _ = url.set_scheme("https");
    }
    judge(&url).map(Go::Page)
}

/// Whether `text` is an address typed without its scheme, so https was a guess.
pub fn scheme_guessed(text: &str) -> bool {
    !names_web_scheme(text.trim())
}

/// The search engine a text that is no address goes to. Nothing is sent before Enter: no
/// suggestions are asked of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    /// Shows no consent page before the first result.
    #[default]
    DuckDuckGo,
    Google,
    Bing,
    Brave,
}

impl Engine {
    pub const ALL: [Engine; 4] = [Engine::DuckDuckGo, Engine::Google, Engine::Bing, Engine::Brave];

    /// As `settings.browserSearch` holds it.
    pub fn id(self) -> &'static str {
        match self {
            Engine::DuckDuckGo => "duckduckgo",
            Engine::Google => "google",
            Engine::Bing => "bing",
            Engine::Brave => "brave",
        }
    }

    pub fn of(id: &str) -> Option<Engine> {
        Engine::ALL.into_iter().find(|e| e.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::DuckDuckGo => "DuckDuckGo",
            Engine::Google => "Google",
            Engine::Bing => "Bing",
            Engine::Brave => "Brave",
        }
    }
}

/// The address of `engine`'s results for `query`.
pub fn search_url(engine: Engine, query: &str) -> String {
    let base = match engine {
        Engine::DuckDuckGo => "https://duckduckgo.com/",
        Engine::Google => "https://www.google.com/search",
        Engine::Bing => "https://www.bing.com/search",
        Engine::Brave => "https://search.brave.com/search",
    };
    let query: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    format!("{base}?q={query}")
}

/// What the address bar takes as a local file (#691): an absolute path (`C:\x\a.html`,
/// `/home/me/a.html`, in quotes as Explorer copies one) or a `file:` address, of an `.html` or
/// `.htm` file. `None`: the text is no file. Nothing is looked at on the disk here:
/// [`crate::page_files::html_file`] does that.
pub fn file_input(input: &str) -> Option<Result<PathBuf, Refusal>> {
    let text = input.trim();
    let text = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text);
    let b = text.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let file_url = text.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:"));
    if !file_url && !drive && !text.starts_with(['/', '\\']) {
        return None;
    }
    let path = if file_url {
        // A host is a share (`file://server/x`); "localhost" the parser has dropped already.
        let u = Url::parse(text).ok().filter(|u| u.host_str().is_none_or(str::is_empty));
        let Some(u) = u else { return Some(Err(Refusal::NotLocalFile)) };
        match u.to_file_path() {
            Ok(path) => path,
            // Another device's path (a Mac's `file:///Users/…` on Windows): no file here.
            Err(()) => return Some(Err(Refusal::NoFile)),
        }
    } else {
        PathBuf::from(text)
    };
    let shown = path.to_string_lossy();
    if crate::agent_tools::path_problem(&shown).is_some() {
        return Some(Err(Refusal::NotLocalFile));
    }
    Some(if is_html(&path) { Ok(path) } else { Err(Refusal::NotHtml) })
}

/// Whether `path` names an HTML file: `.html` or `.htm`, in any case.
pub fn is_html(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
}

/// A `file:` address as a leaf may hold it (#691): an `.html` or `.htm` file on this computer, no
/// share, no query or fragment. Untrusted like every leaf: nothing is looked at on the disk. Judged
/// by the address alone, so another device's file (a Mac's `/Users/…` on Windows) stays the
/// leaf's, and its pane says the file is not found ([`file_input`]).
pub fn file_page_url(raw: &str) -> Option<String> {
    let mut u = Url::parse(raw).ok()?;
    let local = u.scheme() == "file" && u.host_str().is_none_or(str::is_empty);
    let name = u.path_segments().and_then(|mut s| s.next_back());
    let html = name.is_some_and(|n| is_html(Path::new(n)));
    if !local || !html {
        return None;
    }
    u.set_query(None);
    u.set_fragment(None);
    Some(u.into())
}

/// A file page's name and folder, as its `file:` address says them: what `open_url`'s card shows.
pub fn file_page_parts(url: &str) -> Option<(String, String)> {
    let path = Url::parse(url).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some((name, path.parent()?.display().to_string()))
}

/// The address of the file page `url` once folders have other names: `now` says what a path is called
/// then. `None`: it is no file's, or its file is where it was.
pub fn page_went_along(url: &str, now: &dyn Fn(&str) -> String) -> Option<String> {
    let path = Url::parse(url).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()?;
    let path = path.to_str()?;
    let new = Some(now(path)).filter(|new| new != path)?;
    Url::from_file_path(new).ok().map(String::from)
}

/// An address as the field shows it while it has no focus: what is before the host (nothing for
/// https and for this computer, where http is as good), the host with its port, and the rest
/// without its last `/`. The host stays as the parser gives it (punycode), so look-alike letters
/// show. A file's is its path, all of it in the middle.
pub fn shown_address(url: &str) -> (String, String, String) {
    let whole = |text: String| (String::new(), text, String::new());
    let Ok(u) = Url::parse(url) else { return whole(url.to_owned()) };
    if u.scheme() == "file" {
        return whole(u.to_file_path().map_or(url.to_owned(), |p| p.display().to_string()));
    }
    let Some(host) = u.host_str() else { return whole(url.to_owned()) };
    let plain = u.scheme() == "https" || reach(&u) == Reach::Here;
    let before = if plain { String::new() } else { format!("{}://", u.scheme()) };
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let rest = &u[url::Position::BeforePath..];
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    (before, format!("{host}{port}"), rest.to_owned())
}

/// The longest a [`host_of`] gets, in characters: the page picks the URL, and a message shows it.
const HOST_LABEL_MAX: usize = 60;

/// The host of a URL for a one-line message (`data:` for one without a host), or the text itself
/// when it does not parse; cut to [`HOST_LABEL_MAX`] characters.
pub fn host_of(url: &str) -> String {
    host_within(url, HOST_LABEL_MAX)
}

/// [`host_of`], cut to `max` characters. A host loses its beginning: whose site it is stands at
/// its end, and before that its owner writes what they like.
pub fn host_within(url: &str, max: usize) -> String {
    let (label, is_host) = whole_host(url);
    let over = label.chars().count().saturating_sub(max);
    let at = |n: usize| label.char_indices().nth(n).map_or(label.len(), |(at, _)| at);
    match (over, is_host) {
        (0, _) => label,
        (_, true) => format!("\u{2026}{}", &label[at(over)..]),
        (_, false) => format!("{}\u{2026}", &label[..at(max)]),
    }
}

/// Whether two addresses are of one host and port; without a host, of one scheme.
pub fn same_host(a: &str, b: &str) -> bool {
    whole_host(a) == whole_host(b)
}

/// What [`host_of`] cuts, and whether it is a host.
fn whole_host(url: &str) -> (String, bool) {
    match Url::parse(url) {
        Ok(u) => match (u.host_str().filter(|h| !h.is_empty()), u.port()) {
            (Some(host), Some(port)) => (format!("{host}:{port}"), true),
            (Some(host), None) => (host.to_owned(), true),
            (None, _) => (format!("{}:", u.scheme()), false),
        },
        Err(_) => (url.to_owned(), false),
    }
}

/// Why a certificate was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateWhy {
    Expired,
    Name,
    Untrusted,
    Revoked,
    Invalid,
}

/// Why a page did not load, or went away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    Refused,
    NoHost,
    Timeout,
    Offline,
    Reset,
    Redirects,
    Certificate(CertificateWhy),
    Crashed,
    Hangs,
    /// The browser itself, with every page of its store.
    BrowserEnded,
    FileGone,
    /// The engine's own number for anything else.
    Other(i32),
}

/// The error page's title and its faint line, which is empty for some. `host`: the address's host,
/// or a missing file's path.
pub fn error_text(e: &LoadError, host: &str) -> (&'static str, String) {
    let host_line = || host.to_owned();
    match e {
        LoadError::Refused => ("Nothing answers there", format!("{host} refused the connection")),
        LoadError::NoHost => ("Address not found", host_line()),
        LoadError::Timeout => ("No answer in time", host_line()),
        LoadError::Offline => ("No internet connection", String::new()),
        LoadError::Reset => ("Connection lost", host_line()),
        LoadError::Redirects => ("Too many redirects", host_line()),
        LoadError::Certificate(why) => {
            let why = match why {
                CertificateWhy::Expired => "Expired",
                CertificateWhy::Name => "Issued for another name",
                CertificateWhy::Untrusted => "Not trusted",
                CertificateWhy::Revoked => "Revoked",
                CertificateWhy::Invalid => "Invalid",
            };
            ("Certificate problem", format!("{why} \u{b7} {host}"))
        }
        LoadError::Crashed => ("The page crashed", String::new()),
        LoadError::Hangs => ("The page hangs", String::new()),
        LoadError::BrowserEnded => ("The browser ended", String::new()),
        LoadError::FileGone => ("File not found", host_line()),
        // The engine knows no more either.
        LoadError::Other(0) => ("Can't load this page", host_line()),
        LoadError::Other(n) => ("Can't load this page", format!("Error {n}")),
    }
}

/// The responsive preview's sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    /// The page fills the pane (no box).
    Fit,
    Phone,
    Tablet,
    Laptop,
}

impl Device {
    /// In the order the picker offers them, Fit first.
    pub const ALL: [Device; 4] = [Device::Fit, Device::Phone, Device::Tablet, Device::Laptop];

    pub fn id(self) -> &'static str {
        match self {
            Device::Fit => "fit",
            Device::Phone => "phone",
            Device::Tablet => "tablet",
            Device::Laptop => "laptop",
        }
    }

    pub fn of(id: &str) -> Option<Device> {
        Device::ALL.into_iter().find(|d| d.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Device::Fit => "Fit",
            Device::Phone => "Phone",
            Device::Tablet => "Tablet",
            Device::Laptop => "Laptop",
        }
    }

    /// Its size in CSS pixels, portrait; `(0, 0)` for Fit.
    pub fn size(self) -> (f64, f64) {
        match self {
            Device::Fit => (0.0, 0.0),
            Device::Phone => (390.0, 844.0),
            Device::Tablet => (820.0, 1180.0),
            Device::Laptop => (1280.0, 800.0),
        }
    }
}

/// The smallest zoom the page gets. A box that would need less is shown at this zoom and clipped
/// by the pane rather than rendered unreadably small.
pub const MIN_PREVIEW_ZOOM: f64 = 0.25;

/// A box in whole pixels, relative to the stage's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PageBox {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Where the page goes inside a stage of `width` × `height`, and the zoom that makes the box show
/// the device's CSS width. Fit: the whole stage at zoom 1. A device: a box of its size (swapped
/// when rotated) centred in the stage, scaled down to fit when it is larger. Pure CSS-viewport
/// preview, no device emulation (no user agent, no touch, no pixel ratio).
pub fn preview_viewport(width: f64, height: f64, device: Device, rotated: bool) -> (PageBox, f64) {
    let sw = width.floor().max(0.0);
    let sh = height.floor().max(0.0);
    let whole = PageBox { x: 0, y: 0, width: sw as i64, height: sh as i64 };
    if device == Device::Fit || sw == 0.0 || sh == 0.0 {
        return (whole, 1.0);
    }
    let (pw, ph) = device.size();
    let (dw, dh) = if rotated { (ph, pw) } else { (pw, ph) };
    let zoom = (sw / dw).min(sh / dh).clamp(MIN_PREVIEW_ZOOM, 1.0);
    let w = sw.min((dw * zoom).round());
    let h = sh.min((dh * zoom).round());
    let x = ((sw - w) / 2.0).floor();
    let y = ((sh - h) / 2.0).floor();
    (PageBox { x: x as i64, y: y as i64, width: w as i64, height: h as i64 }, zoom)
}

/// `area` less `holes`, as rectangles: what the window still paints around the pages, which show
/// where it paints nothing. Holes do not overlap (panes never do).
pub fn around(area: Rect, holes: &[Rect]) -> Vec<Rect> {
    let mut out = vec![area];
    for hole in holes {
        out = out.into_iter().flat_map(|r| cut(r, *hole)).collect();
    }
    out
}

/// `r` less `hole`: the bands above and below it, and left and right of it between them.
fn cut(r: Rect, hole: Rect) -> Vec<Rect> {
    let (x0, y0) = (hole.x.max(r.x), hole.y.max(r.y));
    let (x1, y1) = ((hole.x + hole.w).min(r.x + r.w), (hole.y + hole.h).min(r.y + r.h));
    if x0 >= x1 || y0 >= y1 {
        return vec![r];
    }
    let bands = [
        Rect { x: r.x, y: r.y, w: r.w, h: y0 - r.y },
        Rect { x: r.x, y: y1, w: r.w, h: r.y + r.h - y1 },
        Rect { x: r.x, y: y0, w: x0 - r.x, h: y1 - y0 },
        Rect { x: x1, y: y0, w: r.x + r.w - x1, h: y1 - y0 },
    ];
    bands.into_iter().filter(|b| b.w > 0.0 && b.h > 0.0).collect()
}

/// What [`secret_name`] knows a name by, in lower case and without `-` and `_`: the whole name, a
/// part of it, its start.
pub const SECRET_NAMES: [&str; 12] = [
    "code",
    "state",
    "nonce",
    "key",
    "sig",
    "sid",
    "otp",
    "ticket",
    "assertion",
    "samlresponse",
    "samlrequest",
    "relaystate",
];
pub const SECRET_PARTS: [&str; 10] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "session",
    "signature",
    "credential",
    "jwt",
    "auth",
];
pub const SECRET_STARTS: [&str; 2] = ["xamz", "xgoog"];

/// Whether a parameter's name says its value is a secret: a sign-in's code, a token, a signature.
pub fn secret_name(name: &str) -> bool {
    let name: String =
        name.chars().filter(|c| !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect();
    SECRET_NAMES.contains(&name.as_str())
        || SECRET_PARTS.iter().any(|part| name.contains(part))
        || SECRET_STARTS.iter().any(|start| name.starts_with(start))
}

/// The longest fragment an address keeps, in characters: a longer one is no place on a page.
const FRAGMENT_MAX: usize = 100;

/// `url` as a leaf and the history keep it, both of which outlive the page and one of which syncs:
/// without what may be a secret (a notebook's `?token=`, a sign-in's `?code=` or `#access_token=`,
/// #509). A page of this computer keeps neither query nor fragment; any other loses its whole query
/// when one name in it is a [`secret_name`]. The page itself keeps the whole address. Empty for
/// what may not load.
pub fn stored_url(url: &str) -> String {
    let Some(mut u) = allowed_url(url).and_then(|u| Url::parse(&u).ok()) else {
        return file_page_url(url).unwrap_or_default();
    };
    let here = reach(&u) == Reach::Here;
    if here || u.query_pairs().any(|(name, _)| secret_name(&name)) {
        u.set_query(None);
    }
    let odd = |f: &str| f.contains('=') || f.chars().count() > FRAGMENT_MAX;
    if here || u.fragment().is_some_and(odd) {
        u.set_fragment(None);
    }
    u.into()
}

/// A browser leaf's stored state (`leaf.browser`). `url` is empty until the user enters one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafState {
    pub url: String,
    /// `None` for Fit.
    pub device: Option<Device>,
    pub rotated: bool,
    /// The program on a server its page is of.
    pub server: Option<OnServer>,
}

impl LeafState {
    /// The leaf's `browser` as it comes from disk or another device: untrusted. The URL is kept
    /// only when it may load, or names an HTML file (#691) whose folder the pane then serves; any
    /// other `file:` URL never reaches the address bar. `None` when the value is no browser state
    /// at all.
    pub fn parse(raw: &Value) -> Option<LeafState> {
        let r = raw.as_object()?;
        let url = r.get("url").and_then(Value::as_str);
        let url = url.and_then(|u| allowed_url(u).or_else(|| file_page_url(u))).unwrap_or_default();
        let device = r.get("device").and_then(Value::as_str).and_then(Device::of);
        Some(LeafState {
            url,
            device: device.filter(|d| *d != Device::Fit),
            rotated: r.get("rotated") == Some(&Value::Bool(true)),
            server: r.get("server").and_then(OnServer::parse),
        })
    }

    /// What the leaf stores: `url` ([`stored_url`]), then the rest only when set.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("url".into(), stored_url(&self.url).into());
        if let Some(device) = self.device {
            out.insert("device".into(), device.id().into());
        }
        if self.rotated {
            out.insert("rotated".into(), true.into());
        }
        if let Some(server) = &self.server {
            out.insert("server".into(), server.to_json());
        }
        Value::Object(out)
    }
}

/// The next zoom from `zoom`, larger or smaller (#515): tenths, 50% to 200%.
pub fn zoom_step(zoom: f64, up: bool) -> f64 {
    let tenths = (zoom * 10.0).round() + if up { 1.0 } else { -1.0 };
    tenths.clamp(5.0, 20.0) / 10.0
}

/// The zoom of each host the user zoomed, `{"example.com": 1.1}`: this device's, for its screen.
pub const ZOOM_KEY: &str = "browserZoom";
/// How many hosts it keeps; the one zoomed longest ago goes first.
const ZOOMED_HOSTS: usize = 100;

/// What the page at `url` shares its zoom with: its host, a server of this computer with its port,
/// as another port is another app, and every HTML file one.
fn zoom_name(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    if u.scheme() == "file" {
        return Some("file:".into());
    }
    let port = u.port().filter(|_| reach(&u) == Reach::Here);
    Some(format!("{}{}", u.host_str()?, port.map(|p| format!(":{p}")).unwrap_or_default()))
}

/// The zoom of the page at `url`, by the setting [`ZOOM_KEY`] (untrusted: from disk).
pub fn zoom_of(setting: Option<&Value>, url: &str) -> f64 {
    let kept = zoom_name(url).and_then(|name| setting?.get(name)?.as_f64());
    kept.filter(|zoom| (0.5..=2.0).contains(zoom)).unwrap_or(1.0)
}

/// The setting [`ZOOM_KEY`] with `zoom` for the page at `url`; 100% needs no entry.
pub fn with_zoom(setting: Option<&Value>, url: &str, zoom: f64) -> Value {
    let mut hosts = setting.and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(name) = zoom_name(url) {
        hosts.shift_remove(&name);
        if zoom != 1.0 {
            hosts.insert(name, zoom.into());
        }
    }
    while hosts.len() > ZOOMED_HOSTS
        && let Some(oldest) = hosts.keys().next().cloned()
    {
        hosts.shift_remove(&oldest);
    }
    Value::Object(hosts)
}

/// What stands before the address: where the page is, or that nothing protects it. None for a
/// page over https, which is what a page is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    /// A server of this computer.
    Local,
    File,
    /// Over http from outside this computer and its network: anyone between may read along.
    NotSecure,
    /// The user went past the certificate's error.
    Unchecked,
}

impl Tag {
    /// The tag of `url`; `unchecked`: its certificate was waved through.
    pub fn of(url: &str, unchecked: bool) -> Option<Tag> {
        let u = Url::parse(url).ok()?;
        let near = reach(&u);
        match u.scheme() {
            "file" => Some(Tag::File),
            "https" if unchecked => Some(Tag::Unchecked),
            "http" | "https" if near == Reach::Here => Some(Tag::Local),
            "http" if near == Reach::Public => Some(Tag::NotSecure),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tag::Local => "Local",
            Tag::File => "File",
            Tag::NotSecure => "Not secure",
            Tag::Unchecked => "Unchecked",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Tag::Local => concat!("A page of ", crate::here!()),
            Tag::File => concat!("A file on ", crate::here!()),
            Tag::NotSecure => "Others on the way can read and change this page",
            Tag::Unchecked => "You went past an error of its certificate",
        }
    }

    pub fn warns(self) -> bool {
        matches!(self, Tag::NotSecure | Tag::Unchecked)
    }
}

/// The host and port of `url` where the user may go past a certificate's error: a server of this
/// computer or its network, whose certificate is often its own. No public one.
pub fn may_trust(url: &str) -> Option<String> {
    let u = Url::parse(url).ok().filter(|u| u.scheme() == "https")?;
    (reach(&u) != Reach::Public)
        .then(|| format!("{}:{}", u.host_str().unwrap_or_default(), u.port().unwrap_or(443)))
}

/// What the bar shows besides Reload, More and the address: in this order they give way, each into
/// the More menu, as a pane gets narrower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarFit {
    pub preview: bool,
    pub forward: bool,
    pub back: bool,
    pub reload: bool,
    /// The last to go but for More.
    pub pick: bool,
    pub address: bool,
}

/// What fits into a bar `width` wide, for buttons of `button` with `gap` between, and an address
/// that needs `address`. `picks`: elements can be picked here at all.
pub fn bar_fit(width: f32, button: f32, gap: f32, address: f32, picks: bool) -> BarFit {
    let room = |buttons: u8| width >= address + f32::from(buttons) * (button + gap);
    let pick = u8::from(picks);
    BarFit {
        preview: room(5 + pick),
        forward: room(4 + pick),
        back: room(3 + pick),
        reload: room(2 + pick),
        pick: picks && room(2),
        address: room(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_moves_in_tenths_between_half_and_double() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.1, false), 1.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
        assert_eq!(zoom_step(2.0, true), 2.0);
        // Ten steps down and up again land where they began: no drift.
        let mut zoom = 1.5;
        for up in [false; 10].into_iter().chain([true; 10]) {
            zoom = zoom_step(zoom, up);
        }
        assert_eq!(zoom, 1.5);
    }

    #[test]
    fn a_zoom_is_the_hosts_and_the_oldest_goes() {
        let one = with_zoom(None, "https://example.com/a", 1.1);
        assert_eq!(one, json!({"example.com": 1.1}));
        assert_eq!(zoom_of(Some(&one), "https://example.com/b?x"), 1.1);
        assert_eq!(zoom_of(Some(&one), "https://www.example.com/"), 1.0);
        let two = with_zoom(Some(&one), "http://localhost:3000/", 0.8);
        assert_eq!(zoom_of(Some(&two), "http://localhost:3000/x"), 0.8);
        assert_eq!(zoom_of(Some(&two), "http://localhost:5173/"), 1.0, "another app");
        assert_eq!(
            with_zoom(Some(&two), "https://example.com/", 1.0),
            json!({"localhost:3000": 0.8})
        );
        let many = (0..150)
            .fold(two, |all, n| with_zoom(Some(&all), &format!("https://{n}.example/"), 1.5));
        assert_eq!(many.as_object().map(Map::len), Some(100));
        assert_eq!(zoom_of(Some(&many), "https://49.example/"), 1.0);
        assert_eq!(zoom_of(Some(&many), "https://50.example/"), 1.5);
        for broken in [json!({"example.com": 90}), json!({"example.com": "1"}), json!([1])] {
            assert_eq!(zoom_of(Some(&broken), "https://example.com/"), 1.0);
        }
    }

    #[test]
    fn a_tag_warns_of_a_page_nothing_protects() {
        let tag = |url| Tag::of(url, false);
        assert_eq!(tag("https://example.com/"), None);
        assert_eq!(tag("http://example.com/"), Some(Tag::NotSecure));
        assert_eq!(tag("http://192.168.1.4:3000/"), None);
        assert_eq!(tag("http://localhost:3000/"), Some(Tag::Local));
        assert_eq!(tag("https://127.0.0.2/"), Some(Tag::Local));
        assert_eq!(tag("file:///home/me/a.html"), Some(Tag::File));
        assert_eq!(Tag::of("https://localhost:3000/", true), Some(Tag::Unchecked));
        assert_eq!(tag(""), None);
        assert_eq!(may_trust("https://localhost:3000/x").as_deref(), Some("localhost:3000"));
        assert_eq!(may_trust("https://nas/").as_deref(), Some("nas:443"));
        assert_eq!(may_trust("https://example.com/"), None);
        assert_eq!(may_trust("http://localhost:3000/"), None);
    }

    #[test]
    fn a_narrow_bar_gives_way_in_its_order() {
        let shown = |width, picks| {
            let fit = bar_fit(width, 28.0, 2.0, 80.0, picks);
            [fit.preview, fit.forward, fit.back, fit.reload, fit.pick, fit.address]
        };
        let last = |n: usize| std::array::from_fn(|at| at >= 6 - n);
        for (width, n) in [(260.0, 6), (259.0, 5), (229.0, 4), (199.0, 3), (169.0, 2), (139.0, 1)] {
            assert_eq!(shown(width, true), last(n), "{width}");
        }
        assert_eq!(shown(109.0, true), [false; 6]);
        // Where nothing can be picked, its room is the others'.
        assert_eq!(shown(230.0, false), [true, true, true, true, false, true]);
        assert_eq!(shown(139.0, false), last(1));
    }

    #[test]
    fn a_typed_text_is_an_address_a_search_or_refused() {
        let pages = [
            ("localhost", "http://localhost/"),
            ("localhost:5173", "http://localhost:5173/"),
            ("  127.0.0.1:8080/app?x=1  ", "http://127.0.0.1:8080/app?x=1"),
            ("[::1]:3000", "http://[::1]:3000/"),
            ("localhost.:3000", "http://localhost.:3000/"),
            ("app.localhost:3000/x", "http://app.localhost:3000/x"),
            ("8.8.8.8", "http://8.8.8.8/"),
            ("8.8.8.8:80", "http://8.8.8.8/"),
            ("192.168.1.10:3000", "http://192.168.1.10:3000/"),
            ("nas/x", "http://nas/x"),
            ("nas:8080", "http://nas:8080/"),
            ("nas/", "http://nas/"),
            ("printer.local", "http://printer.local/"),
            ("example.com", "https://example.com/"),
            ("Example.COM/A?b=c#d", "https://example.com/A?b=c#d"),
            ("example.com:8443", "https://example.com:8443/"),
            ("example.com:443", "https://example.com/"),
            ("example.com:80", "http://example.com/"),
            ("youtube.com/shorts", "https://youtube.com/shorts"),
            ("http://example.com/x", "http://example.com/x"),
            ("HTTP://LOCALHOST:3000/A", "http://localhost:3000/A"),
            ("https://localhost:8443/", "https://localhost:8443/"),
            ("http://www.youtube.com/shorts", "https://www.youtube.com/shorts"),
            ("http://127.1", "http://127.0.0.1/"),
            ("https://example.com/a b", "https://example.com/a%20b"),
            ("example.com/me@home", "https://example.com/me@home"),
        ];
        for (text, url) in pages {
            assert_eq!(address(text), Ok(Go::Page(url.to_owned())), "{text}");
            // What the bar loads, the guards let load.
            assert_eq!(allowed_url(url).as_deref(), Some(url));
        }
        for text in [
            "2.5",
            "1/2",
            "127.1",
            "010.0.0.1",
            "nas",
            "what?",
            "wait...what",
            "...",
            "note: fix this",
            "example.com/a b",
            "me@example.com",
            "localhost:99999",
            "rust borrow checker",
        ] {
            assert_eq!(address(text), Ok(Go::Search(text.to_owned())), "{text}");
        }
        for (text, why) in [
            ("", Refusal::Empty),
            ("   ", Refusal::Empty),
            ("javascript:alert(1)", Refusal::Scheme),
            ("data:text/html,x", Refusal::Scheme),
            ("ws://localhost:3000", Refusal::Scheme),
            ("mailto:me@example.com", Refusal::Scheme),
            ("http://user:pw@example.com", Refusal::Credentials),
            ("http://user@127.0.0.1", Refusal::Credentials),
            ("root:1234@nas", Refusal::Credentials),
            ("http://", Refusal::Invalid),
            ("http://localhost:99999", Refusal::Invalid),
        ] {
            assert_eq!(address(text), Err(why), "{text}");
        }
        assert!(scheme_guessed("example.com") && !scheme_guessed(" HTTPS://example.com"));
    }

    #[test]
    fn a_search_goes_to_the_chosen_engine() {
        let url = search_url(Engine::DuckDuckGo, " a&b=c d/\u{e9} ");
        assert_eq!(url, "https://duckduckgo.com/?q=a%26b%3Dc+d%2F%C3%A9");
        for engine in Engine::ALL {
            assert_eq!(Engine::of(engine.id()), Some(engine));
            let url = search_url(engine, "x y");
            assert!(url.ends_with("?q=x+y") && allowed_url(&url).is_some(), "{url}");
        }
        assert_eq!((Engine::of("other"), Engine::default()), (None, Engine::DuckDuckGo));
    }

    /// Hosts of every kind, each by how near it is.
    const HOSTS: [(Reach, &[&str]); 3] = [
        (
            Reach::Here,
            &[
                "localhost",
                "localhost.",
                "a.localhost",
                "a.b.localhost",
                "127.0.0.1",
                "127.1",
                "0x7f.1",
                "2130706433",
                "127.255.255.254",
                "0.0.0.0",
                "[::1]",
                "[::]",
                "[::ffff:127.0.0.1]",
                "[::127.0.0.1]",
                "[64:ff9b::127.0.0.1]",
            ],
        ),
        (
            Reach::Network,
            &[
                "10.0.0.1",
                "172.16.0.1",
                "172.31.255.255",
                "192.168.1.1",
                "169.254.169.254",
                "100.64.0.1",
                "100.127.0.1",
                "[fc00::1]",
                "[fd12:3456::1]",
                "[fe80::1]",
                "[febf::1]",
                "[::ffff:10.0.0.1]",
                "[64:ff9b::192.168.1.1]",
                "printer.local",
                "box.lan.",
                "x.internal",
                "tv.home.arpa",
                "nas",
            ],
        ),
        (
            Reach::Public,
            &[
                "example.com",
                "localhost.evil.com",
                "notlocalhost.com",
                "local.evil.com",
                "8.8.8.8",
                "11.0.0.1",
                "126.0.0.1",
                "128.0.0.1",
                "172.15.0.1",
                "172.32.0.1",
                "192.167.1.1",
                "169.253.1.1",
                "100.63.0.1",
                "100.128.0.1",
                "[2001:db8::1]",
                "[fec0::1]",
                "[fe00::1]",
            ],
        ),
    ];

    fn at(host: &str) -> String {
        Url::parse(&format!("http://{host}:8080/x")).unwrap().into()
    }

    #[test]
    fn a_host_is_judged_in_every_spelling() {
        for (want, hosts) in HOSTS {
            for host in hosts {
                assert_eq!(reach_of(&at(host)), want, "{host}");
            }
        }
        assert!(Reach::Public < Reach::Network && Reach::Network < Reach::Here);
        for host in ["localhost", "[::1]", "127.0.0.1", "127.255.255.254"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["::1", "LOCALHOST", "127.0.0.1.evil.com", "127.0.0", "127.0.0.1x"] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }

    #[test]
    fn no_page_reaches_inward() {
        let none = HashSet::new();
        for (from, tops) in HOSTS {
            for (to, hosts) in HOSTS {
                let top = at(tops[0]);
                for url in hosts.iter().map(|h| at(h)) {
                    let may = to <= from;
                    let moved = if may { Move::Go } else { Move::Ask };
                    assert_eq!(top_move(Zone::Web, Some(&top), &url, &none), moved, "{top} {url}");
                    assert_eq!(frame_allowed(Zone::Web, &top, &url), may, "{top} {url}");
                    assert_eq!(request_allowed(Zone::Web, &top, &url), may, "{top} {url}");
                    // The user's own word goes anywhere.
                    assert_eq!(top_move(Zone::Web, None, &url, &none), Move::Go, "{url}");
                }
            }
        }
        // A socket is judged by its host too, and a page without a host is nowhere near.
        assert!(!request_allowed(Zone::Web, "https://example.com/", "ws://localhost:3000/"));
        assert_eq!(top_move(Zone::Web, Some("about:blank"), "http://localhost/", &none), Move::Ask);
    }

    /// What a page through a port forward may and may not ask for, and a site in it.
    const OF_SERVER: [(&str, bool); 9] = [
        ("http://localhost:3033/main.js", true),
        ("ws://127.0.0.1:3033/", true),
        ("http://[::1]:5174/a.js", true),
        ("https://cdn.example/a.js", true),
        ("http://localhost:5173/src/secret.ts", false),
        ("http://localhost:30330/", false),
        ("ws://127.0.0.1:9222/", false),
        ("http://192.168.0.1/", false),
        ("http://nas/", false),
    ];

    /// WHEN a page is a server's, behind a port forward, THEN it reaches what leads to that server
    /// and nothing else here, whatever its own address says.
    #[test]
    fn a_servers_page_is_no_page_of_this_computer() {
        let (zone, none) = (Zone::server([3033, 5174]), HashSet::new());
        for page in ["http://localhost:3033/", "http://127.0.0.1:5174/x"] {
            for (to, may) in OF_SERVER {
                assert_eq!(request_allowed(zone, page, to), may, "{page} {to}");
                if let Some(rest) = to.strip_prefix("http") {
                    let (to, moved) =
                        (format!("http{rest}"), if may { Move::Go } else { Move::Ask });
                    assert_eq!(frame_allowed(zone, page, &to), may, "{page} {to}");
                    assert_eq!(top_move(zone, Some(page), &to, &none), moved, "{page} {to}");
                }
            }
        }
        // The site it signs in with gets nothing here either, and leads back to where the pane was.
        let (site, page) = ("https://login.example/", "http://localhost:3033/");
        assert!(!request_allowed(zone, site, page) && !frame_allowed(zone, site, page));
        assert_eq!(top_move(zone, Some(site), page, &none), Move::Ask);
        let known = HashSet::from(["http://localhost:3033".to_owned()]);
        assert_eq!(top_move(zone, Some(site), page, &known), Move::Go);
        assert_eq!(top_move(zone, None, "about:blank", &none), Move::Go);
        // A page of this computer may ask for the same port, as ever.
        assert!(request_allowed(Zone::Web, "http://localhost:5173/", page));
    }

    #[test]
    fn the_top_frame_loads_web_pages_only() {
        let known = HashSet::new();
        let from = Some("https://example.com/");
        for raw in ["mailto:a@b.c", "ms-settings:privacy", "webcal://example.com/a"] {
            assert_eq!(top_move(Zone::Web, from, raw, &known), Move::External, "{raw}");
            assert!(!frame_allowed(Zone::Web, "https://example.com/", raw), "{raw}");
        }
        for raw in ["file:///C:/x.html", "javascript:x", "data:text/html,x", "c:/x", "search-ms:q"]
        {
            assert_eq!(top_move(Zone::Web, from, raw, &known), Move::Refuse, "{raw}");
            assert!(!frame_allowed(Zone::Web, "https://example.com/", raw), "{raw}");
        }
        for raw in ["https://u:p@example.com/", "no address", "about:blank#blocked", "about:blank"]
        {
            assert_eq!(top_move(Zone::Web, from, raw, &known), Move::Refuse, "{raw}");
        }
        assert_eq!(top_move(Zone::Web, None, "about:blank", &known), Move::Go);
        assert!(frame_allowed(Zone::Web, "https://example.com/", "about:blank"));
        assert!(frame_allowed(Zone::Web, "https://example.com/", "about:srcdoc"));
        assert_eq!(allowed_url("localhost:5173"), None, "a bare host is no URL a page has");
        assert_eq!(allowed_url("blob:http://localhost/123"), None);
    }

    /// What Windows opens the same way as a refused scheme is refused too.
    #[test]
    fn a_scheme_that_opens_files_or_folders_never_reaches_a_program() {
        let known = HashSet::new();
        let from = Some("https://example.com/");
        for raw in [
            "search-ms:query=x",
            "SEARCH:query=x",
            "ms-search:x",
            "shell:Downloads",
            "res://a.dll/x.htm",
            "mk:@MSITStore:a.chm",
        ] {
            assert_eq!(top_move(Zone::Web, from, raw, &known), Move::Refuse, "{raw}");
            assert_eq!(external_url(raw), None, "{raw}");
        }
    }

    /// A sign-in that began on this computer comes back to it; the same way back without that
    /// start does not pass.
    #[test]
    fn a_sign_in_comes_back_to_where_it_began() {
        let (app, provider) = ("http://localhost:5173/login", "https://accounts.example.com/auth");
        let back = "http://localhost:5173/callback?code=1";
        let mut known = HashSet::new();
        assert_eq!(top_move(Zone::Web, None, app, &known), Move::Go);
        known.extend(near_origin(app));
        assert_eq!(top_move(Zone::Web, Some(app), provider, &known), Move::Go);
        assert_eq!(near_origin(provider), None);
        assert_eq!(top_move(Zone::Web, Some(provider), back, &known), Move::Go);
        // Another server of this computer is another origin.
        let other = "http://localhost:3000/callback";
        assert_eq!(top_move(Zone::Web, Some(provider), other, &known), Move::Ask);
        assert_eq!(top_move(Zone::Web, Some(provider), back, &HashSet::new()), Move::Ask);
    }

    #[test]
    fn a_feed_is_known_by_its_host() {
        for (_, url) in FEEDS {
            assert_eq!(address(url), Ok(Go::Page(url.to_owned())));
            assert!(is_feed_url(url), "{url}");
        }
        assert!(is_feed_url("https://m.youtube.com/shorts/Ab1"));
        for url in ["https://evilyoutube.com/", "https://youtube.com.evil.com/", "x", ""] {
            assert!(!is_feed_url(url), "{url}");
        }
        for (port, name) in DEV_PORTS {
            let url = dev_url(port);
            assert_eq!(address(&url), Ok(Go::Page(url.clone())));
            assert!(is_local_url(&url) && is_here(&url));
            assert_eq!(dev_name(port), name);
        }
    }

    #[test]
    fn a_servers_port_is_read_off_its_terminal() {
        let vite =
            "  VITE ready\n  Local:   http://localhost:5199/\n  Network: http://10.0.0.7:5199/";
        let two = "Listening on http://0.0.0.0:8123\nsee https://example.com:8443/docs\n\
                   http://127.0.0.1:9000/a?b now http://[::1]:9001";
        assert_eq!(printed_ports([vite]), [5199]);
        assert_eq!(printed_ports([two, vite, two]), [9000, 9001, 8123, 5199]);
        // No port, another computer, another scheme, no address: nothing to ask.
        let none =
            "http://localhost/ http://nas:8080/ https://localhost:8443/ localhost:3000 :4000";
        assert!(printed_ports([none]).is_empty());
        let many = (1..40).map(|n| format!("http://localhost:{}/", 9100 + n));
        assert_eq!(printed_ports(many).len(), PRINTED_MAX);
    }

    #[test]
    fn a_new_window_is_a_tab_unless_its_page_talks_back() {
        use NewWindow::*;
        let link = "https://example.com/docs/page";
        for (url, name, has_size, want) in [
            (link, "", false, Tab { background: false }),
            (link, "_blank", false, Tab { background: false }),
            (link, "help", false, Popup),
            (link, "", true, Popup),
            ("about:blank", "", false, Popup),
            ("", "_blank", false, Popup),
            (
                "https://login.example.com/x?client_id=1&redirect_uri=https%3A%2F%2Fa",
                "",
                false,
                Popup,
            ),
            // One of the two alone is any page.
            ("https://example.com/x?client_id=1", "", false, Tab { background: false }),
            ("https://example.com/login/OAuth/authorize", "", false, Popup),
            ("https://example.com/sso", "_blank", false, Popup),
            ("https://example.com/saml/start?x=1", "", false, Popup),
            // A word of a path is not a segment of it.
            ("https://example.com/authorized-dealers", "", false, Tab { background: false }),
        ] {
            assert_eq!(new_window(url, name, has_size, true, false), want, "{url} {name:?}");
            assert_eq!(new_window(url, name, has_size, false, false), Blocked, "{url} {name:?}");
        }
        assert_eq!(new_window(link, "_blank", false, true, true), Tab { background: true });
    }

    #[test]
    fn every_refusal_has_a_short_line() {
        use Refusal::*;
        for r in [Empty, Invalid, Scheme, Credentials, NotHtml, NoFile, NotLocalFile, WideFolder] {
            assert!((1..56).contains(&r.text().len()), "{r:?}");
        }
    }

    /// Whether `pattern` is found at the start of `text`: only what WebKit's rule language knows,
    /// and a panic for the rest. All of the patterns begin with `^` but the one for any address.
    fn matches(pattern: &str, text: &str) -> bool {
        /// One piece: a set of characters or a group, and whether it may be missing or repeated.
        enum Atom {
            Set(bool, Vec<(char, char)>),
            Group(Vec<Piece>),
        }
        struct Piece(Atom, char);

        fn one(p: &mut std::iter::Peekable<std::str::Chars>) -> char {
            match p.next().expect("an open class") {
                '\\' => p.next().unwrap(),
                c => c,
            }
        }

        fn read(p: &mut std::iter::Peekable<std::str::Chars>, inner: bool) -> Vec<Piece> {
            let mut out = Vec::new();
            while let Some(c) = p.next() {
                let atom = match c {
                    ')' if inner => return out,
                    '(' => Atom::Group(read(p, true)),
                    '[' => {
                        let not = p.next_if_eq(&'^').is_some();
                        let mut set = Vec::new();
                        loop {
                            if p.next_if_eq(&']').is_some() {
                                break;
                            }
                            let from = one(p);
                            // A `-` that ends the class would be itself; none of ours does.
                            let to = if p.next_if_eq(&'-').is_some() { one(p) } else { from };
                            set.push((from, to));
                        }
                        Atom::Set(not, set)
                    }
                    '\\' => {
                        let c = p.next().unwrap();
                        assert!(!c.is_alphanumeric(), "\\{c} is no rule WebKit knows");
                        Atom::Set(false, vec![(c, c)])
                    }
                    '.' => Atom::Set(true, Vec::new()),
                    '|' | '{' | '}' | '$' | '^' | ')' | '*' | '+' | '?' => panic!("{c}"),
                    c => Atom::Set(false, vec![(c, c)]),
                };
                let times = p.next_if(|c| "*+?".contains(*c)).unwrap_or('1');
                out.push(Piece(atom, times));
            }
            assert!(!inner, "an open group");
            out
        }

        /// Every place the pieces can end at, from `at`.
        fn ends(pieces: &[Piece], text: &[char], at: usize) -> Vec<usize> {
            let mut places = vec![at];
            for Piece(atom, times) in pieces {
                let once = |from: usize| match atom {
                    Atom::Group(inner) => ends(inner, text, from),
                    Atom::Set(not, set) => {
                        let hit = |c: &char| set.iter().any(|(a, b)| (a..=b).contains(&c)) != *not;
                        if text.get(from).is_some_and(hit) { vec![from + 1] } else { vec![] }
                    }
                };
                let mut next: Vec<usize> =
                    if "*?".contains(*times) { places.clone() } else { vec![] };
                let mut fresh = places;
                loop {
                    fresh =
                        fresh.into_iter().flat_map(once).filter(|p| !next.contains(p)).collect();
                    fresh.sort_unstable();
                    fresh.dedup();
                    next.extend(&fresh);
                    if fresh.is_empty() || !"*+".contains(*times) {
                        break;
                    }
                }
                places = next;
            }
            places
        }

        let text: Vec<char> = text.chars().collect();
        let pieces = read(&mut pattern.trim_start_matches('^').chars().peekable(), false);
        !ends(&pieces, &text, 0).is_empty()
    }

    /// The list WebKit gets blocks what [`request_allowed`] refuses, and lets a page have its own
    /// kind and everything public.
    #[test]
    fn the_webkit_rules_agree_with_the_guard() {
        let rules: Vec<Value> = serde_json::from_str(&webkit_rules(true, Zone::Web)).unwrap();
        let blocked = |top: &str, to: &str| {
            let text = |v: &Value| v.as_str().unwrap().to_owned();
            rules.iter().any(|rule| {
                let trigger = &rule["trigger"];
                rule["action"]["type"] == "block"
                    && matches(&text(&trigger["url-filter"]), to)
                    && !trigger["unless-top-url"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| matches(&text(p), top))
            })
        };
        for (from, tops) in HOSTS {
            for top in tops.iter().map(|h| at(h)) {
                for (to, hosts) in HOSTS {
                    for url in hosts.iter().map(|h| at(h)) {
                        let blocks = blocked(&top, &url);
                        if !request_allowed(Zone::Web, &top, &url) {
                            assert!(blocks, "{top} gets {url}");
                        }
                        // Two addresses of one page in plain spelling: nothing is lost.
                        if to == Reach::Public
                            || (to <= from
                                && !url.contains("[::")
                                && !top.contains('[')
                                && !url.contains("ff9b"))
                        {
                            assert!(!blocks, "{top} misses {url}");
                        }
                    }
                }
            }
        }
        for url in ["ws://localhost:3000/", "http://user@localhost/", "http://localhost/"] {
            assert!(blocked("https://example.com/", url), "{url}");
        }
        assert!(!blocked("https://example.com/", "https://cdn.example/?u=http://localhost/"));
        let last = rules.last().unwrap();
        assert_eq!(last["action"]["type"], "ignore-previous-rules");
        assert_eq!(last["trigger"]["resource-type"], json!(["document"]));
        // The page itself may go back to where the pane has been; what it frames may not.
        assert_eq!(last["trigger"]["load-context"], json!(["top-frame"]));
        let older = webkit_rules(false, Zone::Web);
        assert!(!older.contains("load-context"), "an older macOS takes no such list");
        assert!(matches(last["trigger"]["url-filter"].as_str().unwrap(), "http://nas/"));
    }

    /// The list for a server's page blocks what the guard refuses it, and says nothing of the pages
    /// of this computer.
    #[test]
    fn the_webkit_rules_of_a_servers_page_agree_too() {
        let rules = |ports: &[u16]| {
            let zone = Zone::server(ports.iter().copied());
            serde_json::from_str::<Vec<Value>>(&webkit_rules(false, zone)).unwrap()
        };
        // As WebKit reads it: a later rule to ignore those before undoes them.
        let blocked = |rules: &[Value], top: &str, to: &str| {
            let text = |v: &Value| v.as_str().unwrap().to_owned();
            rules.iter().fold(false, |blocked, rule| {
                let trigger = &rule["trigger"];
                let for_top = trigger["if-top-url"]
                    .as_array()
                    .is_some_and(|tops| tops.iter().any(|p| matches(&text(p), top)));
                match for_top && matches(&text(&trigger["url-filter"]), to) {
                    true => rule["action"]["type"] == "block",
                    false => blocked,
                }
            })
        };
        let own = rules(&[3033, 5174]);
        for page in ["http://localhost:3033/", "http://127.0.0.1:5174/x"] {
            for (to, may) in OF_SERVER {
                assert_eq!(!blocked(&own, page, to), may, "{page} {to}");
            }
        }
        assert!(!blocked(&own, "http://localhost:5173/", "http://localhost:3000/"));
        // WebKit leaves out the port that the scheme says.
        let plain = rules(&[80]);
        assert!(!blocked(&plain, "http://localhost/", "ws://localhost/"));
        assert!(blocked(&plain, "http://localhost/", "http://localhost:5173/"));
        assert!(blocked(&plain, "http://localhost/", "https://localhost/"));
        assert_eq!(own.last().unwrap()["trigger"]["resource-type"], json!(["document"]));
    }

    #[test]
    fn each_store_has_its_place_on_every_system() {
        let shared = Store::of("https://example.com/", 2, None);
        let local = Store::of("http://localhost/", 1, None);
        assert_eq!((&shared, local), (&Store::Shared, Store::Shared));
        assert_eq!(shared.windows_profile(), "browser-feeds");
        assert_eq!(shared.mac_id_file().as_deref(), Some("feed-store-id"));
        assert_eq!(shared.linux_folder().as_deref(), Some("feeds"));
        let private = Store::of(mockup().1, 2, Some("/work/shop"));
        assert_eq!(private, Store::Private(2), "a file page's, in a project with its own data too");
        assert_eq!(private.windows_profile(), "browser-pane-2");
        assert_eq!((private.mac_id_file(), private.linux_folder()), (None, None));
        let project = Store::of("https://example.com/", 1, Some("/work/shop"));
        let name = project.windows_profile();
        let hash = name.strip_prefix("project-").unwrap();
        assert!(hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
        assert_eq!(project.mac_id_file(), Some(format!("{name}-id")));
        assert_eq!(project.linux_folder(), Some(name.clone()));
        assert_ne!(Store::project("/work/other", false).windows_profile(), name);
        let spelled = |folder| Store::project(folder, true);
        let server = |id: &str| Store::server(&SshRef::Profile { id: id.into() });
        let (ours, file) = (server("box"), server("box").mac_id_file().unwrap());
        assert!(ours.is_kept() && ours.windows_profile().starts_with("server-"));
        assert!(ours.linux_folder().is_some_and(|folder| file == format!("{folder}-id")));
        assert_ne!(ours.windows_profile(), server("other").windows_profile());
        assert_eq!(spelled("C:\\Work\\Shop"), spelled("c:/work/shop/"), "one folder, one store");
        assert_ne!(Store::project("/work/Shop", false), Store::project("/work/shop", false));
        assert!(shared.is_kept() && project.is_kept() && !private.is_kept());
        assert!(!Store::Shut.is_kept() && Store::Shut.windows_profile() != name);
        assert_eq!((Store::Shut.mac_id_file(), Store::Shut.linux_folder()), (None, None));
    }

    #[test]
    fn only_a_page_of_this_computer_is_asked_for() {
        let asked =
            |url: &str| here_addresses(url).iter().map(SocketAddr::to_string).collect::<Vec<_>>();
        assert_eq!(asked("http://localhost:5173/a"), ["127.0.0.1:5173", "[::1]:5173"]);
        assert_eq!(asked("https://localhost/"), ["127.0.0.1:443", "[::1]:443"]);
        assert_eq!(asked("http://127.0.0.2:80/"), ["127.0.0.2:80"]);
        assert_eq!(asked("http://0.0.0.0:3000/"), ["127.0.0.1:3000"]);
        for other in ["https://example.com/", "http://192.168.0.1/", "http://nas:80/", "x"] {
            assert!(asked(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn an_unfocused_address_shows_its_host_apart() {
        let shown = |url: &str| {
            let (a, b, c) = shown_address(url);
            format!("{a}|{b}|{c}")
        };
        assert_eq!(shown("https://example.com/"), "|example.com|");
        assert_eq!(shown("https://example.com/a/b/?q=1#x"), "|example.com|/a/b/?q=1#x");
        assert_eq!(shown("http://localhost:5173/settings"), "|localhost:5173|/settings");
        assert_eq!(shown("http://example.com/a"), "http://|example.com|/a");
        // A look-alike letter shows as what it is.
        assert_eq!(shown("https://\u{430}pple.com/"), "|xn--pple-43d.com|");
        let (path, url, _) = mockup();
        assert_eq!(shown(url), format!("|{path}|"));
        assert_eq!(shown(""), "||");
    }

    #[test]
    fn every_failed_load_says_what_happened() {
        let line = |e| error_text(&e, "localhost:5173");
        assert_eq!(
            line(LoadError::Refused),
            ("Nothing answers there", "localhost:5173 refused the connection".to_owned())
        );
        assert_eq!(
            line(LoadError::Certificate(CertificateWhy::Name)),
            ("Certificate problem", "Issued for another name \u{b7} localhost:5173".to_owned())
        );
        assert_eq!(line(LoadError::Offline), ("No internet connection", String::new()));
        assert_eq!(line(LoadError::Other(9)), ("Can't load this page", "Error 9".to_owned()));
    }

    #[test]
    fn fit_fills_the_stage_at_zoom_1() {
        let whole = PageBox { x: 0, y: 0, width: 640, height: 480 };
        assert_eq!(preview_viewport(640.7, 480.2, Device::Fit, false), (whole, 1.0));
        assert_eq!(preview_viewport(640.0, 480.0, Device::Fit, true), (whole, 1.0));
    }

    #[test]
    fn a_device_that_fits_is_centred_unscaled_and_rotation_swaps_it() {
        let phone = PageBox { x: 305, y: 78, width: 390, height: 844 };
        assert_eq!(preview_viewport(1000.0, 1000.0, Device::Phone, false), (phone, 1.0));
        let turned = PageBox { x: 78, y: 305, width: 844, height: 390 };
        assert_eq!(preview_viewport(1000.0, 1000.0, Device::Phone, true), (turned, 1.0));
    }

    #[test]
    fn a_larger_device_is_scaled_down_keeping_its_css_width() {
        let (b, zoom) = preview_viewport(800.0, 600.0, Device::Tablet, false);
        assert!((zoom - 600.0 / 1180.0).abs() < 1e-9);
        assert_eq!(b.height, 600);
        assert_eq!((b.width as f64 / zoom).round(), 820.0);
        assert_eq!((b.x, b.y), ((800 - b.width) / 2, 0));
    }

    #[test]
    fn the_zoom_has_a_floor_and_the_stage_clips_the_box() {
        let (b, zoom) = preview_viewport(100.0, 100.0, Device::Laptop, false);
        assert_eq!(zoom, MIN_PREVIEW_ZOOM);
        assert_eq!(b, PageBox { x: 0, y: 0, width: 100, height: 100 });
    }

    #[test]
    fn an_empty_stage_is_an_empty_box() {
        let tall = PageBox { height: 500, ..PageBox::default() };
        assert_eq!(preview_viewport(0.0, 500.0, Device::Phone, false).0, tall);
        assert_eq!(preview_viewport(-5.0, 0.0, Device::Fit, false).0, PageBox::default());
    }

    #[test]
    fn fit_comes_first_then_real_portrait_sizes() {
        assert_eq!(Device::ALL[0], Device::Fit);
        assert!(Device::ALL[1..].iter().all(|d| d.size().0 > 0.0));
        assert_eq!(Device::Phone.size(), (390.0, 844.0));
        assert!(Device::ALL.iter().all(|d| Device::of(d.id()) == Some(*d)));
    }

    #[test]
    fn a_leaf_keeps_a_loopback_url_a_device_and_rotation() {
        let full = json!({"url": "http://localhost:5173/", "device": "phone", "rotated": true});
        let state = LeafState::parse(&full).unwrap();
        let url = "http://localhost:5173/".to_owned();
        let device = Some(Device::Phone);
        assert_eq!(state, LeafState { url, device, rotated: true, server: None });
        assert_eq!(state.to_json(), full);
        let fit = json!({"url": "http://localhost/", "device": "fit", "rotated": false});
        assert_eq!(LeafState::parse(&fit).unwrap().to_json(), json!({"url": "http://localhost/"}));
        assert_eq!(LeafState::parse(&json!({"url": ""})).unwrap().to_json(), json!({"url": ""}));
    }

    /// WHEN a pane shows a server's page THEN its leaf keeps which server and where there.
    #[test]
    fn a_leaf_keeps_whose_program_its_page_is_of() {
        let server = json!({"ssh": {"kind": "profile", "id": "box"}, "host": "localhost",
            "port": 47972, "here": 3033});
        let full = json!({"url": "http://localhost:3033/", "server": server});
        let state = LeafState::parse(&full).unwrap();
        assert!(state.server.as_ref().is_some_and(|server| server.place() == "localhost:47972"));
        assert_eq!(state.to_json(), full);
        let odd = json!({"url": "http://localhost:3033/", "server": "box"});
        assert_eq!(LeafState::parse(&odd).unwrap().server, None);
    }

    #[test]
    fn a_kept_address_holds_no_secret() {
        let cut = [
            ("http://localhost:8888/lab/tree?token=abc&x=1#cell", "http://localhost:8888/lab/tree"),
            ("http://127.0.0.1:3000/cb?x=1", "http://127.0.0.1:3000/cb"),
            ("http://a.localhost:5173/#top", "http://a.localhost:5173/"),
            ("https://example.com/cb?code=1&x=2", "https://example.com/cb"),
            ("https://example.com/r?Reset-Token=1", "https://example.com/r"),
            ("https://example.com/r?a=1&access%5Ftoken=2", "https://example.com/r"),
            ("https://idp.example/sso?SAMLRequest=x&RelayState=y", "https://idp.example/sso"),
            ("https://s3.example/f?X-Amz-Signature=x&X-Amz-Date=y", "https://s3.example/f"),
            ("https://example.com/#access_token=t", "https://example.com/"),
        ];
        for (url, kept) in cut {
            assert_eq!(stored_url(url), kept, "{url}");
        }
        assert_eq!(stored_url(&format!("https://e.com/#{}", "x".repeat(101))), "https://e.com/");
        for url in [
            "https://www.youtube.com/watch?v=abc&t=1",
            "https://example.com/docs?page=2#install",
            "http://nas/x?folder=films",
        ] {
            assert_eq!(stored_url(url), url);
        }
        for never in ["", "data:text/html,x", "about:blank", "https://u:p@example.com/"] {
            assert_eq!(stored_url(never), "", "{never}");
        }
        for name in ["state", "KEY", "client_secret", "id-token", "sessionId", "x-goog-date"] {
            assert!(secret_name(name), "{name}");
        }
        for name in ["q", "v", "page", "keyword", "encode", "sort", "zipcode"] {
            assert!(!secret_name(name), "{name}");
        }
        let url = "https://example.com/cb?code=1".to_owned();
        let state = LeafState { url, device: None, rotated: false, server: None };
        assert_eq!(state.to_json(), json!({"url": "https://example.com/cb"}));
    }

    #[test]
    fn a_leaf_drops_a_url_that_may_not_load_and_unknown_fields() {
        let odd = json!({"url": "file:///etc/passwd", "device": "watch", "rotated": "yes"});
        assert_eq!(LeafState::parse(&odd).unwrap().to_json(), json!({"url": ""}));
        let site = json!({"url": "https://example.com/a"});
        assert_eq!(LeafState::parse(&site).unwrap().url, "https://example.com/a");
        for bad in ["javascript:alert(1)", "https://u:p@example.com/", "example.com"] {
            assert_eq!(LeafState::parse(&json!({"url": bad})).unwrap().url, "", "{bad}");
        }
        for not in [json!(null), json!("http://localhost/"), json!([])] {
            assert_eq!(LeafState::parse(&not), None, "{not}");
        }
    }

    #[test]
    fn a_browser_leaf_is_one_with_a_browser_that_is_not_null() {
        assert!(is_browser_leaf(&json!({"type": "leaf", "id": "a", "browser": {"url": ""}})));
        assert!(!is_browser_leaf(&json!({"type": "leaf", "id": "a", "browser": null})));
        assert!(!is_browser_leaf(&json!({"type": "leaf", "id": "a"})));
    }

    #[test]
    fn around_leaves_out_exactly_the_holes() {
        let area = Rect { x: 0.0, y: 0.0, w: 100.0, h: 80.0 };
        let holes = [
            Rect { x: 10.0, y: 10.0, w: 20.0, h: 30.0 },
            Rect { x: 60.0, y: 0.0, w: 40.0, h: 80.0 },
        ];
        let parts = around(area, &holes);
        let sum: f32 = parts.iter().map(|r| r.w * r.h).sum();
        assert_eq!(sum, 100.0 * 80.0 - 20.0 * 30.0 - 40.0 * 80.0);
        let meets = |a: &Rect, b: &Rect| {
            a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
        };
        for (i, p) in parts.iter().enumerate() {
            assert!(holes.iter().all(|h| !meets(p, h)), "{p:?}");
            assert!(parts[i + 1..].iter().all(|q| !meets(p, q)), "{p:?}");
        }
        // A hole outside the area changes nothing; none at all leaves the area whole.
        let far = Rect { x: 200.0, y: 0.0, w: 5.0, h: 5.0 };
        assert_eq!(around(area, &[far]), [area]);
        assert_eq!(around(area, &[]), [area]);
    }

    #[test]
    fn host_of_names_the_host_or_the_text() {
        assert_eq!(host_of("https://evil.com/x"), "evil.com");
        assert_eq!(host_of("http://localhost:3000/"), "localhost:3000");
        assert_eq!(host_of("nonsense"), "nonsense");
        // The page picks the URL: one without a host is its scheme, anything long is cut.
        assert_eq!(host_of(&format!("data:text/html,{}", "x".repeat(100_000))), "data:");
        assert_eq!(host_of("file:///x"), "file:");
        assert_eq!(host_of(&"x".repeat(100_000)), format!("{}\u{2026}", "x".repeat(60)));
        for long in
            [format!("{}:x", "a".repeat(1000)), format!("https://{}.com/", "a".repeat(1000))]
        {
            assert!(host_of(&long).chars().count() <= HOST_LABEL_MAX + 1, "{}", &long[..20]);
        }
    }

    /// Whose site it is stands at a host's end: that much always shows, with the port.
    #[test]
    fn a_long_host_loses_its_beginning() {
        let long = format!("accounts.shop.example.{}.other.example", "session".repeat(20));
        let shown = host_of(&format!("https://{long}:8443/shop.example"));
        assert!(shown.starts_with('\u{2026}'), "{shown}");
        assert!(shown.ends_with("session.other.example:8443"), "{shown}");
        assert_eq!(shown.chars().count(), HOST_LABEL_MAX + 1);
        assert_eq!(host_within("https://a.example/", 7), "\u{2026}example");
        assert_eq!(host_within("https://a.example/", 9), "a.example");
    }

    /// Two hosts are one only when all of them is the same, not what a message shows of them.
    #[test]
    fn hosts_are_compared_whole() {
        let of = |first: &str| format!("https://{first}.{}.example/", "x".repeat(60));
        assert_eq!(host_of(&of("a")), host_of(&of("b")));
        assert!(!same_host(&of("a"), &of("b")));
        assert!(same_host("https://a.example/x", "https://a.example/y?z"));
        assert!(!same_host("https://a.example/", "https://a.example:8443/"));
        assert!(same_host("about:blank", "about:srcdoc"));
    }

    #[test]
    fn the_page_hidden_longest_goes_to_sleep_for_a_ninth() {
        let start = Instant::now();
        let hidden = |pane: PaneId, secs| LivePage {
            pane,
            hidden: Some(start + std::time::Duration::from_secs(secs)),
            busy: false,
        };
        let mut pages: Vec<LivePage> = (1..=7).map(|pane| hidden(pane, 20 - pane)).collect();
        assert_eq!(sleeps(&pages), None, "seven leave room for one more");
        pages.push(LivePage { pane: 8, hidden: None, busy: false });
        assert_eq!(sleeps(&pages), Some(7));
        pages[6].busy = true;
        assert_eq!(sleeps(&pages), Some(6), "a page that plays or downloads stays");
        pages[5].hidden = None;
        assert_eq!(sleeps(&pages), Some(5), "and so does one on the screen");
        pages.iter_mut().for_each(|page| page.hidden = None);
        assert_eq!(sleeps(&pages), None, "with all on screen there is one more");
        pages.push(hidden(9, 1));
        assert_eq!(sleeps(&pages), Some(9), "and a hidden one goes as soon as there is one");
    }

    #[test]
    fn a_projects_own_data_is_kept_by_its_folder() {
        let on = with_own_data(None, "C:\\Work\\Shop", true, true);
        assert_eq!(on, json!(["C:\\Work\\Shop"]));
        assert!(has_own_data(Some(&on), "c:/work/shop/", true), "as projects compare folders");
        assert!(!has_own_data(Some(&on), "C:\\Work", true) && !has_own_data(None, "/work", false));
        let two = with_own_data(Some(&on), "D:\\Site", true, true);
        assert_eq!(
            with_own_data(Some(&two), "c:/work/shop", true, true),
            json!(["D:\\Site", "c:/work/shop"])
        );
        assert_eq!(with_own_data(Some(&two), "c:/work/shop", false, true), json!(["D:\\Site"]));
        let broken = json!({"a": 1});
        assert!(!has_own_data(Some(&broken), "/work", false));
        assert_eq!(with_own_data(Some(&broken), "/work", true, false), json!(["/work"]));
    }

    /// An absolute path in this platform's form, and its `file:` address.
    fn mockup() -> (&'static str, &'static str, &'static str) {
        if cfg!(windows) {
            (
                r"C:\mockups\Port forwards.html",
                "file:///C:/mockups/Port%20forwards.html",
                r"C:\mockups",
            )
        } else {
            ("/mockups/Port forwards.html", "file:///mockups/Port%20forwards.html", "/mockups")
        }
    }

    /// #691: the path of an HTML file, quoted or not, or its `file:` address, is a file; an
    /// address stays one.
    #[test]
    fn the_address_bar_takes_an_html_files_path_or_file_address() {
        let (path, url, dir) = mockup();
        let want = Some(Ok(PathBuf::from(path)));
        assert_eq!(file_input(path), want);
        assert_eq!(file_input(&format!(" \"{path}\" ")), want, "a path as Explorer copies it");
        assert_eq!(file_input(url), want);
        assert!(is_html(Path::new("a.HTM")) && is_html(Path::new("b.Html")));
        let sep = std::path::MAIN_SEPARATOR;
        let refused = [
            (format!("{dir}{sep}notes.txt"), Refusal::NotHtml),
            (format!("{dir}{sep}..{sep}a.html"), Refusal::NotLocalFile),
            (format!("{dir}{sep}a\u{202e}lmth.exe.html"), Refusal::NotLocalFile),
            (r"\\server\share\a.html".to_owned(), Refusal::NotLocalFile),
            ("//server/share/a.html".to_owned(), Refusal::NotLocalFile),
            ("file://server/share/a.html".to_owned(), Refusal::NotLocalFile),
            // A drive letter makes no host local (url 2.5.8 dropped the host before one).
            ("file://server/C:/mockups/a.html".to_owned(), Refusal::NotLocalFile),
        ];
        for (text, why) in refused {
            assert_eq!(file_input(&text), Some(Err(why)), "{text}");
        }
        let typed = ["localhost:5173", "http://localhost:3000/a.html", "youtube.com", "a.html"];
        for address in typed {
            assert_eq!(file_input(address), None, "{address}");
        }
    }
    /// #691: a file's page stays below its folder's address on Trunkr's server; what else it
    /// links to is a page of its own, and no zone or frame loads a `file:` address.
    #[test]
    fn a_files_page_stays_below_its_folders_address() {
        let zone = Zone::File { port: 41234, token: 0xabc };
        let base = zone.file_base().unwrap();
        assert_eq!(base, "http://127.0.0.1:41234/00000000000000000000000000000abc/");
        let (from, known) = (format!("{base}a.html"), HashSet::new());
        let moved = |url: &str| top_move(zone, Some(&from), url, &known);
        for inside in ["a.html", "sub/b.html?x=1#y", "c%20d.html"] {
            assert_eq!(moved(&format!("{base}{inside}")), Move::Go, "{inside}");
        }
        let other = |rest: &str| format!("http://{rest}/00000000000000000000000000000abc/a.html");
        let outside = [
            format!("{base}../x.html"),
            format!("{base}%2e%2e/x.html"),
            format!("{base}sub/%2E%2E/%2e%2E/x.html"),
            "http://127.0.0.1:41234/00000000000000000000000000000abd/a.html".to_owned(),
            other("127.0.0.1:41235"),
            other("localhost:41234"),
            "http://localhost:5173/".to_owned(),
            "https://example.com/".to_owned(),
        ];
        for url in outside {
            assert_eq!(moved(&url), Move::Leave, "{url}");
        }
        assert_eq!(moved(&other("u@127.0.0.1:41234")), Move::Refuse);
        assert_eq!(moved("about:blank"), Move::Refuse);
        assert_eq!(moved(mockup().1), Move::Refuse);
        for zone in [Zone::Web, zone] {
            assert!(!frame_allowed(zone, &from, mockup().1));
        }
        assert!(frame_allowed(zone, &from, "http://localhost:3000/frame"));
        assert!(frame_allowed(zone, &from, "https://fonts.example/x.css"));
    }

    /// #691: a leaf keeps an HTML file's address, without query and fragment, and nothing else of
    /// `file:`.
    #[test]
    fn a_leaf_keeps_an_html_files_address() {
        let (_, url, dir) = mockup();
        let leaf = json!({"url": format!("{url}?x=1#top")});
        assert_eq!(LeafState::parse(&leaf).unwrap().url, url);
        assert_eq!(stored_url(&format!("{url}#top")), url);
        let others = [
            "file:///C:/mockups/a.txt",
            "file://server/share/a.html",
            "file://server/C:/mockups/a.html",
            "file:///etc/passwd",
        ];
        for not in others {
            assert_eq!(LeafState::parse(&json!({"url": not})).unwrap().url, "", "{not}");
        }
        // Another device's file (a Mac's on Windows, and the other way) stays the leaf's: its
        // pane says the file is not found, and no save syncs an empty address back.
        for foreign in ["file:///Users/me/mockups/a.html", "file:///C:/mockups/a.html"] {
            assert_eq!(LeafState::parse(&json!({"url": foreign})).unwrap().url, foreign);
        }
        #[cfg(windows)]
        assert_eq!(file_input("file:///Users/me/mockups/a.html"), Some(Err(Refusal::NoFile)));
        let parts = Some(("Port forwards.html".to_owned(), dir.to_owned()));
        assert_eq!(file_page_parts(url), parts);
        assert!(is_local_page(url) && is_local_page("http://localhost:1/"));
        assert!(!is_local_page("https://www.tiktok.com/") && !is_local_page(""));
    }

    /// An artifact's address is one of the known shapes with one id: nothing else of claude.ai.
    #[test]
    fn an_artifacts_address_is_known_by_its_shape() {
        let artifacts = [
            "https://claude.ai/public/artifacts/0b1c",
            "https://claude.ai/code/artifact/0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d",
            "https://claude.ai/artifact/aB3_x-9",
            "https://claude.ai/artifact/aB3_x-9/?v=2#top",
        ];
        for raw in artifacts {
            assert!(is_claude_artifact_url(raw), "{raw}");
        }
        let others = [
            "https://claude.ai/artifacts",
            "https://claude.ai/artifacts/my",
            "https://claude.ai/code/artifacts",
            "https://claude.ai/public/artifacts",
            "https://claude.ai/artifact/",
            "https://claude.ai/artifact/a/b",
            "https://claude.ai/artifact/a%2Fb",
            "https://claude.ai/chat/1/artifact/2",
            "https://claude.ai/settings",
            "https://www.claude.ai/artifact/a",
            "https://claude.ai.evil.com/artifact/a",
            "http://claude.ai/artifact/a",
        ];
        for raw in others {
            assert!(!is_claude_artifact_url(raw), "{raw}");
        }
        let bare = address("http://claude.ai/public/artifacts/0b1c");
        assert_eq!(bare, Ok(Go::Page(artifacts[0].to_owned())));
    }
}
