//! The browser pane (Electron's `shared/browser-pane.ts` at 1d9af70f, #1226): a pane that shows a
//! web page instead of a terminal, the app the agent next door is building. This is its pure half:
//! which addresses may load, what a leaf stores, and the responsive preview's math.
//!
//! It loads loopback, http(s) to `localhost`, `127.0.0.0/8` or `[::1]` on any port, and the
//! short-video feeds in [`FEED_SITES`] (https only, #296: Shorts, TikTok, Reels beside the agent).
//! Everything else is refused, whether the user typed it or the page's top frame navigates or is
//! redirected to it. The edge cases, each pinned in the tests:
//! - The host is judged AFTER the WHATWG URL parser has made it canonical, never on the raw text:
//!   `http://127.1`, `http://2130706433` and `http://0x7f.0.0.1` all ARE 127.0.0.1, and
//!   `http://localhost.evil.com` or `http://127.0.0.1@evil.com` are evil.com (the second one's
//!   "127.0.0.1" is a user name).
//! - `localhost.` (trailing dot), `*.localhost`, `0.0.0.0` and the IPv4-mapped
//!   `[::ffff:127.0.0.1]` are REFUSED. Each reaches this machine on some resolvers and not on
//!   others; three exact spellings plus the 127/8 range are what a dev server prints.
//! - A user name or password in the URL is refused: nothing local needs one, and an address that
//!   carries one is exactly the kind whose host a reader misjudges.
//! - What the page then loads ITSELF (scripts, fonts, an API on another host, an iframe) is not
//!   restricted: a local front end talking to a remote backend is the common case. The isolation
//!   (its own profile, no bridge, every permission refused) makes the page harmless, not the
//!   address. Only a SUBFRAME's scheme is checked, so no frame can hand off to an OS program.
//! - Loopback and the feeds are two zones the page never crosses on its own: the address bar
//!   picks one ([`top_frame_url`], [`subframe_allowed`]), so a feed's page or its ads can neither
//!   send the pane to a local server nor frame one by a loopback name or address. A public name
//!   that resolves to 127.0.0.1 (`*.nip.io`) is beyond what a host check can see.
//! - A local HTML file (#691) is a third zone ([`Zone::File`]): typed as a path or a `file:`
//!   address ([`file_input`]), it is served from its folder by Manifold on loopback
//!   ([`crate::page_files`]), and its top frame never leaves that folder's address. No `file:`
//!   address ever loads in the pane itself, in any zone or frame.
//! - claude.ai (#691: an artifact beside the agent) is a zone like the feeds ([`Zone::Claude`]):
//!   https only, [`CLAUDE_HOST`] exactly, and the sign-in pages it sends to; its own kept profile
//!   ([`Kept`]), so its login stays and mixes with no feed's.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use url::{Host, Url};

use crate::chrome::Rgba;
use crate::layout::Rect;
use crate::tree::Node;

/// How many browser panes may exist at once, across every tab. A fifth is refused.
pub const MAX_BROWSER_PANES: usize = 4;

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
    Host,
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
            Refusal::Host => "Only localhost, claude.ai, YouTube, TikTok, Instagram",
            Refusal::Credentials => "No user or password in the address",
            Refusal::NotHtml => "Only .html and .htm files",
            Refusal::NoFile => "File not found",
            Refusal::NotLocalFile => "Only a file on this computer",
            Refusal::WideFolder => "Put it in a folder of its own",
        }
    }
}

/// Where a page's top frame stays: the zone the address bar or `open_url` picked. The page never
/// crosses into another one on its own ([`top_frame_url`], [`subframe_allowed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Loopback: the user's own servers.
    Local,
    /// The feeds, and their sign-in pages.
    Feed,
    /// claude.ai and its sign-in pages (#691).
    Claude,
    /// One local HTML file's folder, as Manifold serves it on loopback `port` under `token`
    /// ([`crate::page_files`], #691): the top frame stays below `/<token>/`.
    File { port: u16, token: u128 },
}

/// A profile a page lives in that keeps what it holds (a login): the feeds' one, or claude.ai's
/// (#691). A local page's is its own, new for each page, which nothing keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    Feeds,
    Claude,
}

impl Kept {
    /// The kept profile the page of `url` lives in; `None` for a local page (an HTML file's too)
    /// and for no address yet.
    pub fn of(url: &str) -> Option<Kept> {
        if url.is_empty() || is_local_page(url) {
            return None;
        }
        Zone::of(url).kept()
    }
}

impl Zone {
    /// The zone of an address the address bar judged ([`normalize_input`]): loopback, claude.ai
    /// or a feed.
    pub fn of(url: &str) -> Zone {
        if is_local_url(url) {
            Zone::Local
        } else if is_claude_url(url) {
            Zone::Claude
        } else {
            Zone::Feed
        }
    }

    /// A new page's zone before its first address: that of the profile it was made in.
    pub fn first(kept: Option<Kept>) -> Zone {
        match kept {
            None => Zone::Local,
            Some(Kept::Feeds) => Zone::Feed,
            Some(Kept::Claude) => Zone::Claude,
        }
    }

    /// The kept profile its pages live in; `None`: one of their own.
    pub fn kept(self) -> Option<Kept> {
        match self {
            Zone::Feed => Some(Kept::Feeds),
            Zone::Claude => Some(Kept::Claude),
            Zone::Local | Zone::File { .. } => None,
        }
    }

    /// Where a file zone's pages are: `http://127.0.0.1:<port>/<token>/`.
    pub fn file_base(self) -> Option<String> {
        match self {
            Zone::File { port, token } => Some(format!("http://127.0.0.1:{port}/{token:032x}/")),
            _ => None,
        }
    }
}

/// Whether a host, as the URL parser gives it (lower case, IPv4 as four decimal octets, IPv6
/// compressed in brackets), names this machine's loopback interface.
pub fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "[::1]" {
        return true;
    }
    let Some(rest) = host.strip_prefix("127.") else { return false };
    let octet = |o: &str| (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit());
    let octets: Vec<&str> = rest.split('.').collect();
    octets.len() == 3 && octets.into_iter().all(octet)
}

/// The sites besides loopback a pane may show, each with its subdomains, over https only.
pub const FEED_SITES: [&str; 4] = ["youtube.com", "youtu.be", "tiktok.com", "instagram.com"];

/// The dev servers an empty pane offers (#299): a port and what usually listens on it.
pub const DEV_PORTS: [(u16, &str); 5] =
    [(3000, "Next.js"), (5173, "Vite"), (4200, "Angular"), (8000, "Django"), (8080, "Webpack")];

/// The address of the dev server on `port`.
pub fn dev_url(port: u16) -> String {
    format!("http://localhost:{port}/")
}

/// A feed an empty pane offers (#299): its site, what of it it plays, where, and the two brand
/// colours its card is washed in, top and bottom.
pub struct Feed {
    pub site: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub tint: (Rgba, Rgba),
}

pub const FEEDS: [Feed; 3] = [
    Feed {
        site: "YouTube",
        name: "Shorts",
        url: "https://www.youtube.com/shorts",
        tint: (Rgba::hex(0xFF0033), Rgba::hex(0x8C0020)),
    },
    Feed {
        site: "TikTok",
        name: "For You",
        url: "https://www.tiktok.com/",
        tint: (Rgba::hex(0x25F4EE), Rgba::hex(0xFE2C55)),
    },
    Feed {
        site: "Instagram",
        name: "Reels",
        url: "https://www.instagram.com/reels/",
        tint: (Rgba::hex(0xFA7E1E), Rgba::hex(0x962FBF)),
    },
];

/// Whether a host, as the URL parser gives it, is one of [`FEED_SITES`] or a subdomain of one.
fn is_feed_host(host: &str) -> bool {
    FEED_SITES
        .iter()
        .any(|s| host == *s || host.strip_suffix(s).is_some_and(|sub| sub.ends_with('.')))
}

/// claude.ai (#691): exactly this host, no subdomain, over https only.
pub const CLAUDE_HOST: &str = "claude.ai";

/// Whether an address is on claude.ai, over https.
pub fn is_claude_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some(CLAUDE_HOST))
}

/// Whether an address is one claude.ai artifact's: `/public/artifacts/<id>` (published from a
/// chat), `/code/artifact/<id>` or `/artifact/<id>` (as Claude Code's Artifact tool names one).
/// All an agent's `open_url` opens there: never the user's chats, settings or list of artifacts
/// in the signed-in profile.
pub fn is_claude_artifact_url(raw: &str) -> bool {
    let Some(url) = Url::parse(raw).ok().filter(|_| is_claude_url(raw)) else { return false };
    let plain = |id: &str| {
        !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    match url.path().trim_matches('/').split('/').collect::<Vec<_>>().as_slice() {
        ["public", "artifacts", id] | ["code", "artifact", id] | ["artifact", id] => plain(id),
        _ => false,
    }
}

/// The one rule the address bar and the navigation guard share, so they never disagree.
fn judge(u: &Url) -> Result<String, Refusal> {
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(Refusal::Scheme);
    }
    let host = u.host_str().unwrap_or_default();
    let https_site = is_feed_host(host) || host == CLAUDE_HOST;
    if !is_loopback_host(host) && !(https_site && u.scheme() == "https") {
        return Err(Refusal::Host);
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(Refusal::Credentials);
    }
    Ok(u.as_str().to_owned())
}

/// Whether an address is on loopback (the toolbar's "Local" tag), not a feed.
pub fn is_local_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| u.host_str().is_some_and(is_loopback_host))
}

/// Whether an address is a local page: on loopback, or an HTML file (#691). The rest is a feed's.
pub fn is_local_page(raw: &str) -> bool {
    is_local_url(raw) || file_page_url(raw).is_some()
}

/// An ABSOLUTE URL a navigation is about to commit: its canonical form when it may load, else
/// `None`. Never adds a scheme.
pub fn allowed_url(raw: &str) -> Option<String> {
    judge(&Url::parse(raw).ok()?).ok()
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

/// What the user typed into the address bar: the URL to load, or why not. A bare
/// `localhost:5173`, `127.0.0.1:8080/path` or `[::1]:3000` gets `http://`, a feed or claude.ai
/// (bare or `http://`) `https://`; surrounding whitespace goes.
pub fn normalize_input(input: &str) -> Result<String, Refusal> {
    let text = input.trim();
    if text.is_empty() {
        return Err(Refusal::Empty);
    }
    let with_scheme = if has_scheme(text) { text.to_owned() } else { format!("http://{text}") };
    let mut url = Url::parse(&with_scheme).map_err(|_| Refusal::Invalid)?;
    let https_site = |h: &str| is_feed_host(h) || h == CLAUDE_HOST;
    if url.scheme() == "http" && url.host_str().is_some_and(https_site) {
        let _ = url.set_scheme("https");
    }
    judge(&url)
}

/// Where a feed's "Sign in" and "Continue with" go (#513): exact hosts, https only. A feed's top
/// frame may visit them ([`top_frame_url`]); the address bar takes none of them.
pub const SIGN_IN_HOSTS: [&str; 4] =
    ["accounts.google.com", "www.facebook.com", "m.facebook.com", "appleid.apple.com"];

fn is_sign_in(u: &Url) -> bool {
    u.scheme() == "https"
        && u.host_str().is_some_and(|h| SIGN_IN_HOSTS.contains(&h))
        && u.username().is_empty()
        && u.password().is_none()
}

/// A page of [`SIGN_IN_HOSTS`]: all a feed's popup may load in the pane.
pub fn sign_in_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| is_sign_in(&u))
}

/// Where the top frame may go in `zone`: [`allowed_url`] in that same zone, from a feed or
/// claude.ai their [`SIGN_IN_HOSTS`] too, and in a file's zone only what lies below its folder's
/// address (the parser has taken out every `..` by then).
pub fn top_frame_url(zone: Zone, raw: &str) -> Option<String> {
    if let Some(base) = zone.file_base() {
        return Url::parse(raw).ok().map(String::from).filter(|u| u.starts_with(&base));
    }
    if zone.kept().is_some() && sign_in_url(raw) {
        return Some(raw.to_owned());
    }
    allowed_url(raw).filter(|u| Zone::of(u) == zone)
}

/// A subframe may load any http(s) page (the page's own business) and `about:blank`/`about:srcdoc`,
/// but no other scheme: `mailto:` or `ms-settings:` would hand off to an OS program. Under a feed
/// or claude.ai no frame whose host [`names_loopback`]; a file's page frames what a loopback page
/// may.
pub fn subframe_allowed(zone: Zone, raw: &str) -> bool {
    raw == "about:blank"
        || raw == "about:srcdoc"
        || Url::parse(raw).is_ok_and(|u| {
            (u.scheme() == "http" || u.scheme() == "https")
                && (zone.kept().is_none() || !names_loopback(&u))
        })
}

/// What the address bar takes as a local file (#691): an absolute path (`C:\x\a.html`,
/// `/home/me/a.html`, in quotes as Explorer copies one) or a `file:` address, of an `.html` or
/// `.htm` file. `None`: the text is an address, for [`normalize_input`]. Nothing is looked at on
/// the disk here: [`crate::page_files::html_file`] does that.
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

/// Whether a URL's host is loopback in a spelling some resolver takes: 127/8, `localhost.`,
/// any `*.localhost` (Chromium sends them to 127.0.0.1), `0.0.0.0`, `[::]` and loopback as IPv4
/// in IPv6. Wider than [`is_loopback_host`], which judges what the address bar loads.
fn names_loopback(u: &Url) -> bool {
    let v4 = |ip: std::net::Ipv4Addr| ip.is_loopback() || ip.is_unspecified();
    match u.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => v4(ip),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.is_unspecified() || ip.to_ipv4().is_some_and(v4)
        }
        None => false,
    }
}

/// The longest a [`host_of`] gets, in characters: the page picks the URL, and a toast shapes it.
const HOST_LABEL_MAX: usize = 60;

/// The host of a URL for a one-line message (`data:` for one without a host), or the text itself
/// when it does not parse; cut to [`HOST_LABEL_MAX`] characters.
pub fn host_of(url: &str) -> String {
    let label = match Url::parse(url) {
        Ok(u) => match (u.host_str().filter(|h| !h.is_empty()), u.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => format!("{}:", u.scheme()),
        },
        Err(_) => url.to_owned(),
    };
    match label.char_indices().nth(HOST_LABEL_MAX) {
        Some((at, _)) => format!("{}\u{2026}", &label[..at]),
        None => label,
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

/// `url` as a leaf stores it: a local page's origin and path. Its query or fragment can hold a
/// token (a notebook's `?token=`, an OAuth callback's `?code=` or `#access_token=`) that the config
/// would keep and Sync carry (#509); the page itself keeps the whole address. A feed's address is
/// only ever what the user typed or a tile: kept as it is.
pub fn stored_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) if u.host_str().is_some_and(is_loopback_host) => {
            u.set_query(None);
            u.set_fragment(None);
            u.into()
        }
        _ => file_page_url(url).unwrap_or_else(|| url.to_owned()),
    }
}

/// A browser leaf's stored state (`leaf.browser`). `url` is empty until the user enters one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafState {
    pub url: String,
    /// `None` for Fit.
    pub device: Option<Device>,
    pub rotated: bool,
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
        })
    }

    /// What the leaf stores: `url` ([`stored_url`]), then `device` and `rotated` only when set, as
    /// Electron writes it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("url".into(), stored_url(&self.url).into());
        if let Some(device) = self.device {
            out.insert("device".into(), device.id().into());
        }
        if self.rotated {
            out.insert("rotated".into(), true.into());
        }
        Value::Object(out)
    }
}

/// The zoom a click on - or + gives from `zoom` (#515): tenths, 50% to 200%.
pub fn zoom_step(zoom: f64, up: bool) -> f64 {
    let tenths = (zoom * 10.0).round() + if up { 1.0 } else { -1.0 };
    tenths.clamp(5.0, 20.0) / 10.0
}

/// How many recent pages the start page keeps, and how long a title of one gets.
pub const RECENT_MAX: usize = 5;
const RECENT_TITLE_MAX: usize = 80;

/// What a local page leaves in the recent list (#515): its address without query and fragment
/// (a `?token=` or `?code=` is never stored); `None` for a feed and for what may not load.
pub fn recent_entry(url: &str) -> Option<String> {
    let mut u = Url::parse(&allowed_url(url)?).ok()?;
    if !u.host_str().is_some_and(is_loopback_host) {
        return None;
    }
    u.set_query(None);
    u.set_fragment(None);
    Some(u.into())
}

/// `list` with the page at `url` first, once, at most [`RECENT_MAX`]; a feed changes nothing.
pub fn push_recent(list: &mut Vec<(String, String)>, url: &str, title: &str) {
    let Some(url) = recent_entry(url) else { return };
    list.retain(|(u, _)| *u != url);
    list.insert(0, (url, title.chars().take(RECENT_TITLE_MAX).collect()));
    list.truncate(RECENT_MAX);
}

/// The recent list as its file has it: untrusted, so every address is judged again.
pub fn parse_recent(raw: &Value) -> Vec<(String, String)> {
    let mut list = Vec::new();
    for row in raw.as_array().map(Vec::as_slice).unwrap_or_default().iter().rev() {
        let title = row.get("title").and_then(Value::as_str).unwrap_or_default();
        if let Some(url) = row.get("url").and_then(Value::as_str) {
            push_recent(&mut list, url, title);
        }
    }
    list
}

/// The recent list as its file stores it.
pub fn recent_json(list: &[(String, String)]) -> Value {
    let row = |(url, title): &(String, String)| {
        Value::Object(Map::from_iter([
            ("url".to_owned(), url.clone().into()),
            ("title".to_owned(), title.clone().into()),
        ]))
    };
    Value::Array(list.iter().map(row).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn recent_pages_are_local_and_carry_no_query() {
        let entry = recent_entry("http://localhost:8888/lab?token=secret#cell");
        assert_eq!(entry.as_deref(), Some("http://localhost:8888/lab"));
        assert_eq!(recent_entry("https://www.youtube.com/shorts"), None);
        assert_eq!(recent_entry("https://accounts.google.com/"), None);
        assert_eq!(recent_entry("file:///etc/passwd"), None);

        let mut list = Vec::new();
        for n in 1..=7 {
            push_recent(&mut list, &format!("http://localhost:{}/?q=1", 3000 + n), "App");
        }
        assert_eq!(list.len(), RECENT_MAX);
        assert_eq!(list[0].0, "http://localhost:3007/");
        // A page seen again moves to the front, once, with its new title.
        push_recent(&mut list, "http://localhost:3005/#top", "Again");
        assert_eq!(list[0], ("http://localhost:3005/".to_owned(), "Again".to_owned()));
        assert_eq!(list.iter().filter(|(u, _)| u == "http://localhost:3005/").count(), 1);
        push_recent(&mut list, "https://www.tiktok.com/", "Feed");
        assert_eq!(list[0].1, "Again");

        // The file comes back as it was written, and a hand-edited one is judged again.
        assert_eq!(parse_recent(&recent_json(&list)), list);
        let edited = json!([
            {"url": "https://evil.com/", "title": "x"},
            {"url": "http://localhost:1/?code=1", "title": 7},
            "junk",
        ]);
        assert_eq!(parse_recent(&edited), [("http://localhost:1/".to_owned(), String::new())]);
        assert!(parse_recent(&json!({"url": "http://localhost:1/"})).is_empty());
    }

    fn ok(url: &str) -> Result<String, Refusal> {
        Ok(url.to_owned())
    }

    #[test]
    fn the_address_bar_adds_http_to_a_bare_loopback_address() {
        assert_eq!(normalize_input("localhost:5173"), ok("http://localhost:5173/"));
        assert_eq!(normalize_input("localhost"), ok("http://localhost/"));
        let padded = normalize_input("  127.0.0.1:8080/app?x=1  ");
        assert_eq!(padded, ok("http://127.0.0.1:8080/app?x=1"));
        assert_eq!(normalize_input("[::1]:3000"), ok("http://[::1]:3000/"));
        assert_eq!(normalize_input("localhost:5173/path"), ok("http://localhost:5173/path"));
    }

    #[test]
    fn an_explicit_scheme_stays_and_case_becomes_canonical() {
        assert_eq!(normalize_input("https://localhost:8443/"), ok("https://localhost:8443/"));
        assert_eq!(normalize_input("HTTP://LOCALHOST:3000/A"), ok("http://localhost:3000/A"));
        assert_eq!(normalize_input("http://[::1]:3000"), ok("http://[::1]:3000/"));
    }

    #[test]
    fn the_canonical_host_is_judged() {
        assert_eq!(normalize_input("http://127.1"), ok("http://127.0.0.1/"));
        assert_eq!(normalize_input("http://2130706433"), ok("http://127.0.0.1/"));
        assert_eq!(normalize_input("http://0x7f.0.0.1:9"), ok("http://127.0.0.1:9/"));
        assert_eq!(normalize_input("127.42.0.9:3000"), ok("http://127.42.0.9:3000/"));
        assert_eq!(normalize_input("http://[0:0:0:0:0:0:0:1]/"), ok("http://[::1]/"));
    }

    #[test]
    fn a_host_that_only_looks_local_is_refused() {
        for raw in [
            "http://localhost.evil.com",
            "localhost.evil.com:5173",
            // "127.0.0.1" is the USER NAME here; the host is evil.com.
            "http://127.0.0.1@evil.com",
            "http://evil.com/#@localhost",
            r"http://evil.com\@localhost",
            "example.com",
            "http://128.0.0.1",
            "http://192.168.1.10:3000",
            // The documented edge spellings.
            "http://localhost.:3000",
            "http://app.localhost:3000",
            "http://0.0.0.0:3000",
            "http://[::ffff:127.0.0.1]:3000",
        ] {
            assert_eq!(normalize_input(raw), Err(Refusal::Host), "{raw}");
        }
    }

    #[test]
    fn credentials_are_refused_even_on_loopback() {
        assert_eq!(normalize_input("http://user:pw@localhost:3000"), Err(Refusal::Credentials));
        assert_eq!(normalize_input("http://user@127.0.0.1"), Err(Refusal::Credentials));
    }

    #[test]
    fn every_scheme_but_http_and_https_is_refused() {
        for raw in [
            "file:///etc/passwd",
            "file:C:/Windows",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "about:blank",
            "ws://localhost:3000",
            "chrome://settings",
            "manifold-pane:x",
            "mailto:a@localhost",
        ] {
            assert_eq!(normalize_input(raw), Err(Refusal::Scheme), "{raw}");
        }
        // `word:digits` reads as host:port (what makes `localhost:5173` work): refused all the
        // same.
        assert_eq!(normalize_input("manifold-pane:1"), Err(Refusal::Host));
    }

    #[test]
    fn empty_and_unparsable_input_is_refused() {
        assert_eq!(normalize_input(""), Err(Refusal::Empty));
        assert_eq!(normalize_input("   "), Err(Refusal::Empty));
        assert_eq!(normalize_input("http://localhost:99999"), Err(Refusal::Invalid));
        assert_eq!(normalize_input("http://"), Err(Refusal::Invalid));
    }

    #[test]
    fn every_refusal_has_a_short_line() {
        use Refusal::*;
        for r in
            [Empty, Invalid, Scheme, Host, Credentials, NotHtml, NoFile, NotLocalFile, WideFolder]
        {
            assert!((1..56).contains(&r.text().len()), "{r:?}");
        }
    }

    #[test]
    fn the_navigation_guard_passes_loopback_and_refuses_the_rest() {
        for raw in ["http://localhost:5173/a#b", "https://127.0.0.1/", "http://[::1]:8080/x"] {
            assert_eq!(allowed_url(raw).as_deref(), Some(raw));
        }
        // A bare host is no URL a navigation commits.
        assert_eq!(allowed_url("localhost:5173"), None);
        for raw in [
            "http://localhost.evil.com/",
            "http://127.0.0.1@evil.com/",
            "https://example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "about:blank",
            "http://0.0.0.0/",
            "http://user@localhost/",
            "blob:http://localhost/123",
            "http://localhost./",
            "http://[::ffff:127.0.0.1]/",
        ] {
            assert_eq!(allowed_url(raw), None, "{raw}");
        }
    }

    #[test]
    fn only_the_parsers_canonical_hosts_are_loopback() {
        for host in ["localhost", "[::1]", "127.0.0.1", "127.255.255.254"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["::1", "LOCALHOST", "127.0.0.1.evil.com", "127.0.0", "127.0.0.1x"] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }

    #[test]
    fn a_feed_loads_over_https_with_its_subdomains() {
        assert_eq!(normalize_input("youtube.com/shorts"), ok("https://youtube.com/shorts"));
        assert_eq!(normalize_input("www.tiktok.com"), ok("https://www.tiktok.com/"));
        assert_eq!(normalize_input("youtu.be/Ab1"), ok("https://youtu.be/Ab1"));
        let reels = normalize_input("http://www.instagram.com/reels/");
        assert_eq!(reels, ok("https://www.instagram.com/reels/"));
        let upper = normalize_input("HTTPS://M.YouTube.com/shorts/Ab1");
        assert_eq!(upper, ok("https://m.youtube.com/shorts/Ab1"));
        for raw in ["https://www.youtube.com/shorts/x", "https://consent.youtube.com/m?a=1"] {
            assert_eq!(allowed_url(raw).as_deref(), Some(raw));
        }
        let tiktok = json!({"url": "https://www.tiktok.com/"});
        assert_eq!(LeafState::parse(&tiktok).unwrap().url, "https://www.tiktok.com/");
        assert!(!is_local_url("https://www.tiktok.com/"));
        assert!(is_local_url("http://localhost:5173/") && !is_local_url(""));
    }

    #[test]
    fn a_host_that_only_looks_like_a_feed_is_refused() {
        for raw in [
            "evilyoutube.com",
            "youtube.com.evil.com",
            "https://youtube.com./",
            "https://youtube.com@evil.com/",
            "https://evil.com/#.youtube.com",
            "https://www.youtube.com./",
            "cdninstagram.com",
            "https://accounts.google.com/",
        ] {
            assert_eq!(normalize_input(raw), Err(Refusal::Host), "{raw}");
        }
        assert_eq!(normalize_input("https://u@www.youtube.com/"), Err(Refusal::Credentials));
        // The address bar upgrades http; a page that navigates to it is refused.
        assert_eq!(allowed_url("http://www.youtube.com/"), None);
        assert_eq!(allowed_url("https://www.youtube.com.evil.com/"), None);
    }

    #[test]
    fn a_subframe_may_load_http_and_about_blank_only() {
        for raw in [
            "https://www.youtube.com/embed/x",
            "http://localhost:3000/frame",
            "about:blank",
            "about:srcdoc",
        ] {
            assert!(subframe_allowed(Zone::Local, raw), "{raw}");
        }
        for raw in ["mailto:a@b.c", "ms-settings:privacy", "file:///x", "javascript:x", "x y"] {
            assert!(!subframe_allowed(Zone::Local, raw), "{raw}");
            assert!(!subframe_allowed(Zone::Feed, raw), "{raw}");
        }
    }

    #[test]
    fn every_quick_start_tile_loads_as_it_is() {
        for (port, server) in DEV_PORTS {
            let url = dev_url(port);
            assert_eq!(normalize_input(&url), Ok(url.clone()), "{server}");
            assert!(is_local_url(&url), "{server}");
        }
        for feed in FEEDS {
            assert_eq!(normalize_input(feed.url).as_deref(), Ok(feed.url), "{}", feed.site);
            assert!(!is_local_url(feed.url), "{}", feed.site);
        }
    }

    #[test]
    fn a_feed_reaches_its_sign_in_pages_and_nothing_else_new() {
        for raw in [
            "https://accounts.google.com/ServiceLogin?service=youtube",
            "https://www.facebook.com/login.php",
            "https://m.facebook.com/dialog/oauth",
            "https://appleid.apple.com/auth/authorize",
        ] {
            assert_eq!(top_frame_url(Zone::Feed, raw).as_deref(), Some(raw));
            assert!(sign_in_url(raw), "{raw}");
            // Not from a local page, and never from the address bar.
            assert_eq!(top_frame_url(Zone::Local, raw), None, "{raw}");
            assert_eq!(normalize_input(raw), Err(Refusal::Host), "{raw}");
        }
        for raw in [
            "http://accounts.google.com/",
            "https://google.com/",
            "https://mail.google.com/",
            "https://accounts.google.com.evil.com/",
            "https://evil.com/?accounts.google.com",
            "https://user@accounts.google.com/",
            "https://facebook.com.evil.com/",
            "https://apple.com/",
        ] {
            assert_eq!(top_frame_url(Zone::Feed, raw), None, "{raw}");
        }
        // A popup loads a sign-in page only: no feed, whatever opened it.
        for raw in ["https://www.tiktok.com/@a", "https://www.youtube.com/shorts", "about:blank"] {
            assert!(!sign_in_url(raw), "{raw}");
        }
    }

    #[test]
    fn the_page_never_crosses_between_loopback_and_a_feed() {
        let (local, feed) = ("http://localhost:5173/", "https://www.tiktok.com/@a");
        assert_eq!(top_frame_url(Zone::Local, local).as_deref(), Some(local));
        assert_eq!(top_frame_url(Zone::Feed, feed).as_deref(), Some(feed));
        // A feed's page (its ads) can't send the pane to a dev server, nor a local page to a feed.
        assert_eq!(top_frame_url(Zone::Feed, local), None);
        assert_eq!(top_frame_url(Zone::Feed, "http://127.0.0.1:3000/api/reset"), None);
        assert_eq!(top_frame_url(Zone::Local, feed), None);
        assert_eq!(top_frame_url(Zone::Local, "https://evil.com/"), None);
        // Nor frame one by any name or address of this machine; a local page frames what it
        // likes, as before.
        for raw in [
            "http://localhost:3000/frame",
            "http://app.localhost:5173/",
            "https://a.b.localhost/",
            "http://localhost.:3000/",
            "http://0.0.0.0:8080/",
            "http://127.1/",
            "http://[::1]/",
            "http://[::]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:0.0.0.0]/",
        ] {
            assert!(!subframe_allowed(Zone::Feed, raw), "{raw}");
            assert!(subframe_allowed(Zone::Local, raw), "{raw}");
        }
        assert!(subframe_allowed(Zone::Feed, "https://localhost.evil.com/"));
        assert!(subframe_allowed(Zone::Feed, "https://notlocalhost/"));
        assert!(subframe_allowed(Zone::Feed, "https://www.youtube.com/embed/x"));
        assert!(subframe_allowed(Zone::Local, "https://www.youtube.com/embed/x"));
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
        assert_eq!(state, LeafState { url, device: Some(Device::Phone), rotated: true });
        assert_eq!(state.to_json(), full);
        let fit = json!({"url": "http://localhost/", "device": "fit", "rotated": false});
        assert_eq!(LeafState::parse(&fit).unwrap().to_json(), json!({"url": "http://localhost/"}));
        assert_eq!(LeafState::parse(&json!({"url": ""})).unwrap().to_json(), json!({"url": ""}));
    }

    #[test]
    fn a_local_leaf_stores_no_query_or_fragment() {
        let url = "http://localhost:8888/lab/tree?token=abc&x=1#cell".to_owned();
        let state = LeafState { url, device: None, rotated: false };
        assert_eq!(state.to_json(), json!({"url": "http://localhost:8888/lab/tree"}));
        assert_eq!(stored_url("http://127.0.0.1:3000/cb?code=xyz"), "http://127.0.0.1:3000/cb");
        assert_eq!(stored_url("http://[::1]:5173/#access_token=t"), "http://[::1]:5173/");
        // A feed's address is what the user typed: kept whole.
        let typed = "https://www.youtube.com/watch?v=abc#t=1";
        assert_eq!(stored_url(typed), typed);
        assert_eq!(stored_url(""), "");
    }

    #[test]
    fn a_leaf_drops_a_url_that_may_not_load_and_unknown_fields() {
        let odd = json!({"url": "file:///etc/passwd", "device": "watch", "rotated": "yes"});
        assert_eq!(LeafState::parse(&odd).unwrap().to_json(), json!({"url": ""}));
        let remote = json!({"url": "https://evil.com/"});
        assert_eq!(LeafState::parse(&remote).unwrap().url, "");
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
        assert_eq!(MAX_BROWSER_PANES, 4);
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

    /// #691: a file's page stays below its folder's address on Manifold's server; no other zone
    /// goes there, and no zone or frame loads a `file:` address.
    #[test]
    fn a_files_page_stays_below_its_folders_address() {
        let zone = Zone::File { port: 41234, token: 0xabc };
        let base = zone.file_base().unwrap();
        assert_eq!(base, "http://127.0.0.1:41234/00000000000000000000000000000abc/");
        for inside in ["a.html", "sub/b.html?x=1#y", "c%20d.html"] {
            let url = format!("{base}{inside}");
            assert_eq!(top_frame_url(zone, &url), Some(url.clone()), "{inside}");
        }
        let other = |rest: &str| format!("http://{rest}/00000000000000000000000000000abc/a.html");
        let outside = [
            format!("{base}../x.html"),
            format!("{base}%2e%2e/x.html"),
            format!("{base}sub/%2E%2E/%2e%2E/x.html"),
            "http://127.0.0.1:41234/00000000000000000000000000000abd/a.html".to_owned(),
            other("127.0.0.1:41235"),
            other("localhost:41234"),
            other("u@127.0.0.1:41234"),
            "http://localhost:5173/".to_owned(),
            "https://www.youtube.com/shorts".to_owned(),
            "https://accounts.google.com/".to_owned(),
            mockup().1.to_owned(),
        ];
        for url in outside {
            assert_eq!(top_frame_url(zone, &url), None, "{url}");
        }
        assert_eq!(top_frame_url(Zone::Feed, &format!("{base}a.html")), None);
        for zone in [Zone::Local, Zone::Feed, zone] {
            assert_eq!(top_frame_url(zone, mockup().1), None);
            assert!(!subframe_allowed(zone, mockup().1));
        }
        assert!(subframe_allowed(zone, "http://localhost:3000/frame"));
        assert!(subframe_allowed(zone, "https://fonts.example/x.css"));
        assert_eq!((zone.kept(), Zone::first(Some(Kept::Feeds))), (None, Zone::Feed));
        assert_eq!(Zone::first(None), Zone::Local);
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

    /// #691: claude.ai is a zone of its own like the feeds: https, exactly its host, and the
    /// sign-in pages it sends to; no other zone goes there, and it frames no loopback page.
    #[test]
    fn claude_ai_is_a_zone_of_its_own() {
        let artifact = "https://claude.ai/public/artifacts/0b1c";
        assert_eq!(normalize_input("claude.ai/public/artifacts/0b1c"), ok(artifact));
        assert_eq!(normalize_input("http://claude.ai/public/artifacts/0b1c"), ok(artifact));
        assert_eq!((Zone::of(artifact), Kept::of(artifact)), (Zone::Claude, Some(Kept::Claude)));
        assert_eq!(top_frame_url(Zone::Claude, artifact).as_deref(), Some(artifact));
        let google = "https://accounts.google.com/o/oauth2/auth?client_id=x";
        assert_eq!(top_frame_url(Zone::Claude, google).as_deref(), Some(google));
        let elsewhere = [
            "https://www.youtube.com/shorts",
            "http://localhost:3000/",
            "https://evil.com/",
            "https://www.claude.ai/",
            "https://claude.ai.evil.com/",
            "http://claude.ai/x",
        ];
        for raw in elsewhere {
            assert_eq!(top_frame_url(Zone::Claude, raw), None, "{raw}");
        }
        assert_eq!(top_frame_url(Zone::Feed, artifact), None);
        assert_eq!(top_frame_url(Zone::Local, artifact), None);
        assert!(!subframe_allowed(Zone::Claude, "http://localhost:3000/"));
        assert!(subframe_allowed(Zone::Claude, "https://a.claudeusercontent.com/"));
        for raw in ["https://www.claude.ai/", "https://api.claude.ai/", "claude.ai.evil.com"] {
            assert_eq!(normalize_input(raw), Err(Refusal::Host), "{raw}");
        }
        assert_eq!(LeafState::parse(&json!({"url": artifact})).unwrap().url, artifact);
        // An artifact's address is one of the known shapes with one id: nothing else there.
        let artifacts = [
            artifact,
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
            "http://claude.ai/artifact/a",
        ];
        for raw in others {
            assert!(!is_claude_artifact_url(raw), "{raw}");
        }
        assert_eq!(Kept::of("https://www.tiktok.com/"), Some(Kept::Feeds));
        assert_eq!((Kept::of("http://localhost:1/"), Kept::of("")), (None, None));
    }
}
