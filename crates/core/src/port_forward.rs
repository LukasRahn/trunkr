//! Port forward profiles (#387). One profile is one forward through one SSH server (an SSH profile
//! or a `~/.ssh/config` host), switched on and off by hand and run as `ssh -N` without a terminal.
//! Stored in `settings.portForwards`, which Settings Sync carries to every device; whether one is
//! on stays on each device (`settings.portForwardsOn`).
//!
//! Every stored entry is untrusted (a sync, a hand edit) and checked again at every start.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use serde_json::{Map, Value, json};

use crate::ssh::{
    CONNECT_TIMEOUT, KEEPALIVE_ARGS, SshRef, build_args, connection_of, field_error, parse_port,
    shell_host,
};
use crate::ssh_reconnect::{
    Decision, Evidence, ExitReason, MAX_ATTEMPTS, Reconnect, Stopped, exit_reason_from_log,
};

/// Most forwards the list holds: a bound on a synced list.
pub const MAX_FORWARDS: usize = 50;
/// Longer than any DNS name (253).
const HOST_MAX: usize = 255;
const ID_MAX: usize = 64;
const NAME_MAX: usize = 80;

const PORT_RANGE: &str = "Port must be 1\u{2013}65535";
const NO_SERVER: &str = "Pick a server";
const NO_PROFILE: &str = "Its server is no longer in Settings";

/// What every forward's ssh gets first (ssh keeps the first value it sees, so a profile's own
/// `RequestTTY=yes` or `LogLevel=QUIET` cannot win): no command, no terminal, no X11 or agent, and
/// an exit when the forward cannot listen. VERBOSE prints ssh's `Authenticated to` line. Never a
/// connection master, nor one's client: a forward held by a persisting master would go on
/// listening after it was switched off.
const FORWARD_OPTIONS: [&str; 20] = [
    "-N",
    "-T",
    "-o",
    "ExitOnForwardFailure=yes",
    "-o",
    "LogLevel=VERBOSE",
    "-o",
    "ForwardX11=no",
    "-o",
    "ForwardAgent=no",
    "-o",
    "PermitLocalCommand=no",
    "-o",
    "RemoteCommand=none",
    "-o",
    "RequestTTY=no",
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
];

/// What an ssh gets when no askpass lease answers for it: ssh asks nothing at all,
/// neither itself nor through the user's own askpass program, and fails instead.
pub fn no_questions(args: Vec<String>) -> Vec<String> {
    ["-o", "BatchMode=yes"].into_iter().map(String::from).chain(args).collect()
}

/// What the message says when a forward went off with nobody watching (a retry, the restore at
/// start).
pub fn stopped_line(name: &str, why: &str) -> String {
    format!("{name} is off: {why}")
}

/// Which way it forwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `-L`: a port here reaches a target as the server sees it.
    Local,
    /// `-R`: a port on the server reaches a target as this device sees it.
    Remote,
    /// `-D`: a SOCKS proxy here that connects out through the server.
    Socks,
}

impl Kind {
    /// In the order a new forward offers them (#393).
    pub const ALL: [Kind; 3] = [Kind::Local, Kind::Remote, Kind::Socks];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Local => "local",
            Kind::Remote => "remote",
            Kind::Socks => "socks",
        }
    }

    /// Its name in the editor: the new forward's choice, the open one's heading.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Local => "Local",
            Kind::Remote => "Remote",
            Kind::Socks => "SOCKS",
        }
    }

    /// What it does, in one sentence beside its name.
    pub fn about(self) -> &'static str {
        match self {
            Kind::Local => "A port here reaches a host behind the server",
            Kind::Remote => concat!("A port on the server reaches ", crate::here!()),
            Kind::Socks => "Browse as the server",
        }
    }

    fn named(s: &str) -> Option<Kind> {
        match s {
            "local" => Some(Kind::Local),
            "remote" => Some(Kind::Remote),
            "socks" => Some(Kind::Socks),
            _ => None,
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Kind::Local => "-L",
            Kind::Remote => "-R",
            Kind::Socks => "-D",
        }
    }
}

/// One stored forward that passed [`parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortForward {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Where it listens: this device for local and SOCKS, the server for remote.
    pub port: u16,
    /// Where it leads (bracketed when IPv6); `None` for SOCKS.
    pub host: Option<String>,
    pub host_port: Option<u16>,
    pub ssh: SshRef,
}

impl PortForward {
    /// `host:port` of the target; empty for SOCKS.
    fn target(&self) -> String {
        match (&self.host, self.host_port) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            _ => String::new(),
        }
    }

    /// The flag's argument. Local and SOCKS listen on loopback whatever an ssh_config's
    /// `GatewayPorts` says; remote names no bind address, so the server's own setting decides.
    fn spec(&self) -> String {
        match self.kind {
            Kind::Local => format!("localhost:{}:{}", self.port, self.target()),
            Kind::Remote => format!("{}:{}", self.port, self.target()),
            Kind::Socks => format!("localhost:{}", self.port),
        }
    }
}

/// A name or an IPv4 address: letters, digits, `.`, `_` and `-`, not leading with `-`.
fn host_name(s: &str) -> bool {
    (1..=HOST_MAX).contains(&s.len())
        && !s.starts_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// A target, `host:port`, as it goes to ssh. An IPv6 literal must be bracketed: ssh splits the
/// spec at its colons.
pub(crate) fn parse_target(t: &str) -> Option<String> {
    let (host, port) = match t.strip_prefix('[') {
        Some(inner) => {
            let (v6, port) = inner.split_once("]:")?;
            let hex = v6.chars().all(|c| c.is_ascii_hexdigit() || ":.".contains(c));
            if !(v6.contains(':') && hex && v6.len() <= HOST_MAX) {
                return None;
            }
            (format!("[{v6}]"), port)
        }
        None => {
            let (host, port) = t.split_once(':')?;
            if !host_name(host) {
                return None;
            }
            (host.to_string(), port)
        }
    };
    Some(format!("{host}:{}", parse_port(port)?))
}

/// A port as stored: a JSON integer 1–65535, never a string.
fn port_of(v: Option<&Value>) -> Option<u16> {
    v?.as_u64().and_then(|n| u16::try_from(n).ok()).filter(|&p| p >= 1)
}

/// A stored forward, checked as untrusted, or why it does not run (short, for its row).
pub fn parse(v: &Value) -> Result<PortForward, String> {
    check(v).map_err(|(_, why)| why)
}

/// [`parse`], and the field of the editor that is wrong, where it is one.
pub fn check(v: &Value) -> Result<PortForward, (Option<Field>, String)> {
    let at = |field: Field, why: &str| (Some(field), why.to_owned());
    let broken = |why: &str| (None, why.to_owned());
    let text = |key: &str| v.get(key).and_then(Value::as_str);
    let id = text("id").filter(|id| {
        (1..=ID_MAX).contains(&id.len())
            && id.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
    });
    let id = id.ok_or_else(|| broken("Broken entry"))?.to_owned();
    let name = text("name").unwrap_or_default();
    if name.is_empty() {
        return Err(at(Field::Name, "Enter a name"));
    }
    if name.chars().count() > NAME_MAX {
        return Err(at(Field::Name, "Name is too long"));
    }
    if name.chars().any(char::is_control) {
        return Err(at(Field::Name, "Name must not contain control characters"));
    }
    let kind = text("kind").and_then(Kind::named).ok_or_else(|| broken("Unknown kind"))?;
    let port = port_of(v.get("port")).ok_or_else(|| at(Field::Port, PORT_RANGE))?;
    let (host, host_port) = match kind {
        Kind::Socks => {
            if v.get("host").is_some() || v.get("hostPort").is_some() {
                return Err(broken("SOCKS has no target"));
            }
            (None, None)
        }
        Kind::Local | Kind::Remote => {
            let host = text("host").unwrap_or_default();
            if host.is_empty() {
                return Err(at(Field::Host, "Enter a target, for example localhost"));
            }
            if parse_target(&format!("{host}:1")).is_none() {
                return Err(at(Field::Host, "Not a host name"));
            }
            let host_port = port_of(v.get("hostPort")).ok_or_else(|| {
                let empty = v.get("hostPort").is_none_or(|port| port == "");
                let why =
                    if empty { "Enter the target's port, for example 5432" } else { PORT_RANGE };
                at(Field::HostPort, why)
            })?;
            (Some(host.to_owned()), Some(host_port))
        }
    };
    let ssh = match v.get("ssh").and_then(SshRef::from_json) {
        Some(SshRef::Adhoc(_)) | None => return Err(at(Field::Server, NO_SERVER)),
        Some(r) => r,
    };
    Ok(PortForward { id, name: name.to_owned(), kind, port, host, host_port, ssh })
}

/// `settings.portForwards` as a list: empty when absent or not a list, at most [`MAX_FORWARDS`].
pub fn list(settings: &Value) -> Vec<Value> {
    let items = settings.get("portForwards").and_then(Value::as_array);
    items.map(|l| l.iter().take(MAX_FORWARDS).cloned().collect()).unwrap_or_default()
}

/// Every stored entry: what a save or a delete edits, since writing [`list`]'s first
/// [`MAX_FORWARDS`] back would drop the rest (a sync's union can hold more).
fn stored(settings: &Map<String, Value>) -> Vec<Value> {
    settings.get("portForwards").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `settings.portForwards` with `f` saved over the entry of its id, or added while there is room;
/// `None` when there is none.
pub fn saved(settings: &Map<String, Value>, f: &PortForward) -> Option<Vec<Value>> {
    let mut all = stored(settings);
    let entry = to_json(f);
    match all.iter().position(|e| e.get("id").and_then(Value::as_str) == Some(f.id.as_str())) {
        Some(i) => all[i] = entry,
        None if all.len() < MAX_FORWARDS => all.push(entry),
        None => return None,
    }
    Some(all)
}

/// Why a new forward is not saved.
pub fn full_text() -> String {
    format!("At most {MAX_FORWARDS} forwards")
}

/// The name of another forward of `list` that takes the same port as `f` (as they are stored): here,
/// or for one from a server on that server. Only one of the two can be on at a time.
pub fn same_port<'a>(list: &'a [Value], f: &Value) -> Option<&'a str> {
    let remote = |f: &Value| f.get("kind").and_then(Value::as_str) == Some("remote");
    let port = |f: &Value| f.get("port").and_then(Value::as_u64);
    let taken = port(f)?;
    let twin = list.iter().find(|other| {
        other.get("id") != f.get("id")
            && port(other) == Some(taken)
            && remote(other) == remote(f)
            && (!remote(f) || other.get("ssh") == f.get("ssh"))
    })?;
    Some(twin.get("name").and_then(Value::as_str).unwrap_or("Another forward"))
}

/// The first port from `from` on that no forward of `list` has.
pub fn free_port(list: &[Value], from: u16) -> u16 {
    let taken =
        |port: u16| list.iter().any(|f| f.get("port").and_then(Value::as_u64) == Some(port.into()));
    (from..=u16::MAX).find(|port| !taken(*port)).unwrap_or(from)
}

/// `settings.portForwards` without forward `id`.
pub fn deleted(settings: &Map<String, Value>, id: &str) -> Vec<Value> {
    let mut all = stored(settings);
    all.retain(|e| e.get("id").and_then(Value::as_str) != Some(id));
    all
}

/// How a forward is stored, keys in this order.
pub fn to_json(f: &PortForward) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), f.id.clone().into());
    m.insert("name".into(), f.name.clone().into());
    m.insert("kind".into(), f.kind.as_str().into());
    m.insert("port".into(), f.port.into());
    if let (Some(h), Some(p)) = (&f.host, f.host_port) {
        m.insert("host".into(), h.clone().into());
        m.insert("hostPort".into(), p.into());
    }
    let ssh = match &f.ssh {
        SshRef::Profile { id } => json!({"kind": "profile", "id": id}),
        SshRef::ConfigHost { host } => json!({"kind": "config-host", "host": host}),
        SshRef::Adhoc(_) => Value::Null,
    };
    m.insert("ssh".into(), ssh);
    Value::Object(m)
}

/// How one forward's ssh is started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardSpawn {
    pub args: Vec<String>,
    /// What the server is called: the profile's name, else its host.
    pub label: String,
    /// The profile's stored password (encrypted), to answer its prompt once.
    pub password_enc: Option<String>,
    /// The profile's own key: the one key whose passphrase the stored password may answer.
    pub identity_file: Option<String>,
}

fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn profile<'a>(profiles: &'a [Value], id: &str) -> Option<&'a Value> {
    profiles.iter().find(|p| text(p, "id") == Some(id))
}

/// The ssh call for `f`, or why there is none: [`FORWARD_OPTIONS`] first, then the server's own
/// options, the keep-alive, the connect timeout, the forward, the destination.
pub fn spawn(
    f: &PortForward,
    profiles: &[Value],
    key_exists: &dyn Fn(&str) -> bool,
) -> Result<ForwardSpawn, String> {
    let mut args: Vec<String> = FORWARD_OPTIONS.iter().map(|a| a.to_string()).collect();
    let spec = f.spec();
    let mut defaults: Vec<&str> = KEEPALIVE_ARGS.to_vec();
    defaults.extend(CONNECT_TIMEOUT);
    defaults.extend([f.kind.flag(), spec.as_str()]);
    match &f.ssh {
        SshRef::Adhoc(_) => Err(NO_SERVER.into()),
        SshRef::ConfigHost { host } => {
            if host.starts_with('-') || host.trim().is_empty() || shell_host(host) {
                return Err("Its server's address is not valid".into());
            }
            args.extend(defaults.iter().map(|a| a.to_string()));
            args.push(host.clone());
            Ok(ForwardSpawn { args, label: host.clone(), password_enc: None, identity_file: None })
        }
        SshRef::Profile { id } => {
            let p = profile(profiles, id).ok_or(NO_PROFILE)?;
            if let Some(problem) = field_error(p) {
                return Err(problem);
            }
            args.extend(build_args(p, key_exists, &defaults));
            let label = text(p, "name").or_else(|| text(p, "host")).unwrap_or("ssh").to_owned();
            Ok(ForwardSpawn {
                args,
                label,
                password_enc: text(p, "passwordEnc").map(str::to_owned),
                identity_file: text(p, "identityFile").map(str::to_owned),
            })
        }
    }
}

/// Windows' ssh connects a forwarded connection to `localhost` on `::1` only (#391): a server on
/// 127.0.0.1 got an empty reply. So the app passes a remote forward's `localhost` target as the
/// loopback address that listens, 127.0.0.1, else ::1, else 127.0.0.1, into `args` as [`spawn`]
/// built them. `listens` checks one address. The stored forward keeps `localhost`.
/// shortcut: picked when ssh starts; a server started later on ::1 only is missed until the
/// forward restarts.
pub fn pin_localhost(f: &PortForward, args: &mut [String], listens: impl Fn(SocketAddr) -> bool) {
    let (Kind::Remote, Some(host), Some(port)) = (f.kind, f.host.as_deref(), f.host_port) else {
        return;
    };
    if !host.eq_ignore_ascii_case("localhost") {
        return;
    }
    let spec = f.spec();
    let Some(arg) = args.iter_mut().find(|a| **a == spec) else { return };
    let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    let ip = if !listens(v4) && listens(v6) { "[::1]" } else { "127.0.0.1" };
    *arg = format!("{}:{ip}:{port}", f.port);
}

/// What a forward connects with, as one string: its kind, ports, target and server, and for an SSH
/// profile the fields that decide where ssh connects and as whom. A name or a stored password does
/// not count. Taken from the raw entry, so a broken one still has one.
pub fn fingerprint(f: &Value, profiles: &[Value]) -> String {
    let ssh = f.get("ssh").cloned().unwrap_or(Value::Null);
    let conn = match SshRef::from_json(&ssh) {
        Some(SshRef::Profile { id }) => profile(profiles, &id).map_or(Value::Null, connection_of),
        _ => Value::Null,
    };
    let parts = json!([f.get("kind"), f.get("port"), f.get("host"), f.get("hostPort"), ssh, conn]);
    parts.to_string()
}

/// Its row's line: `8080 → db:5432`, `Server 9000 → localhost:3000`, `SOCKS 1080`.
pub fn summary(f: &PortForward) -> String {
    match f.kind {
        Kind::Local => format!("{} \u{2192} {}", f.port, f.target()),
        Kind::Remote => format!("Server {} \u{2192} {}", f.port, f.target()),
        Kind::Socks => format!("SOCKS {}", f.port),
    }
}

/// The sentence under the picture: what happens, with the real values.
pub fn sentence(f: &PortForward, server: &str) -> String {
    match (f.kind, f.host.as_deref(), f.host_port) {
        (Kind::Local, Some(host), Some(port)) if names_itself(host) => format!(
            "Open localhost:{} here \u{2192} reaches port {port} on {server} itself.",
            f.port
        ),
        (Kind::Local, ..) => format!(
            "Open localhost:{} here \u{2192} reaches {} as {server} sees it.",
            f.port,
            f.target()
        ),
        // Another machine than this PC is reached as this PC sees it (#690: an agent's card says
        // so, not that it stays on this PC).
        (Kind::Remote, Some(host), _) if !names_itself(host) => format!(
            "Port {} on {server} \u{2192} reaches {} as {} sees it.",
            f.port,
            f.target(),
            crate::here!()
        ),
        (Kind::Remote, ..) => {
            let here = crate::here!();
            format!("Port {} on {server} \u{2192} reaches {} on {here}.", f.port, f.target())
        }
        (Kind::Socks, ..) => {
            format!("Set a SOCKS proxy to localhost:{} \u{2192} browse as {server}.", f.port)
        }
    }
}

/// A target host that names the machine it is seen from (#690): the SSH server for Local, this PC
/// for Remote. The picture then hangs its port under that machine instead of drawing one of its
/// own. Empty counts: a Remote forward's empty host is `localhost`, and a new forward's picture
/// shows the common case.
pub fn names_itself(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    matches!(host.as_str(), "" | "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

/// A stored forward that does what `f` would (#701), which `add_port_forward` points to instead
/// of adding another: through the same server, the same way, to the same target, with
/// `localhost`, `127.0.0.1` and `::1` as one host. A Local one may listen on another port here; a
/// Remote one needs the same port on the server; any SOCKS one through the server does.
pub fn same_job<'a>(forwards: &'a [Value], f: &PortForward) -> Option<&'a Value> {
    let host = |p: &PortForward| match p.host.as_deref() {
        Some(h) if !names_itself(h) => h.to_ascii_lowercase(),
        _ => String::new(),
    };
    let target = |p: &PortForward| (host(p), p.host_port);
    forwards.iter().find(|v| {
        parse(v).is_ok_and(|o| {
            o.ssh == f.ssh
                && o.kind == f.kind
                && match f.kind {
                    Kind::Local => target(&o) == target(f),
                    Kind::Remote => o.port == f.port && target(&o) == target(f),
                    Kind::Socks => true,
                }
        })
    })
}

/// A part of the picture (#690), lit while one of its fields is typed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// This PC and the tag under it.
    Pc,
    /// The SSH server.
    Server,
    /// The tag under the SSH server.
    ServerTag,
    /// The machine past the server and its tag.
    Third,
}

/// A field of the editor. All but the name belong to a part of the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Port,
    Server,
    Host,
    HostPort,
}

/// The machine past the server: a Local forward's target on another host, or SOCKS' internet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Third {
    pub name: String,
    pub tag: String,
    /// Anywhere: drawn as a globe, not a server.
    pub internet: bool,
}

/// What the picture shows (#690), from the editor's fields as typed: This PC, a wall whose one
/// hole is the SSH port, the SSH server, and a third machine when the forward leads past the
/// server. A port hangs as a tag under the machine it lives on. An empty port shows as `?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scene {
    /// The tag under This PC.
    pub pc_tag: String,
    /// The tag under the server: a Local target on the server itself, a Remote forward's port.
    pub server_tag: Option<String>,
    pub third: Option<Third>,
    /// The tag whose port cannot be reached directly: a dashed line from it ends in the wall.
    pub blocked: Option<Part>,
    /// The tunnel carries towards This PC (Remote).
    pub towards_pc: bool,
}

pub fn scene(kind: Kind, port: &str, host: &str, host_port: &str) -> Scene {
    let shown = |s: &str| match s.trim() {
        "" => "?".to_owned(),
        s => s.to_owned(),
    };
    let (port, host_port) = (shown(port), shown(host_port));
    let host = match host.trim() {
        "" => "localhost".to_owned(),
        h if h.contains(':') && !h.starts_with('[') => format!("[{h}]"),
        h => h.to_owned(),
    };
    let here = format!("localhost:{port}");
    match kind {
        Kind::Local if names_itself(&host) => Scene {
            pc_tag: here,
            server_tag: Some(format!("{host}:{host_port}")),
            third: None,
            blocked: Some(Part::Pc),
            towards_pc: false,
        },
        Kind::Local => Scene {
            pc_tag: here,
            server_tag: None,
            third: Some(Third { name: host, tag: format!("port {host_port}"), internet: false }),
            blocked: Some(Part::Pc),
            towards_pc: false,
        },
        Kind::Remote => Scene {
            pc_tag: format!("{host}:{host_port}"),
            server_tag: Some(here),
            third: None,
            blocked: Some(Part::ServerTag),
            towards_pc: true,
        },
        Kind::Socks => Scene {
            pc_tag: here,
            server_tag: None,
            third: Some(Third {
                name: "Internet".into(),
                tag: "any address".into(),
                internet: true,
            }),
            blocked: None,
            towards_pc: false,
        },
    }
}

/// The part of the picture `field` belongs to; `host` is the target as typed.
pub fn part_of(kind: Kind, field: Field, host: &str) -> Option<Part> {
    Some(match (kind, field) {
        (_, Field::Name) => return None,
        (_, Field::Server) => Part::Server,
        (Kind::Local | Kind::Socks, Field::Port) => Part::Pc,
        (Kind::Local, Field::Host | Field::HostPort) if names_itself(host) => Part::ServerTag,
        (Kind::Local, Field::Host | Field::HostPort) => Part::Third,
        (Kind::Remote, Field::Port) => Part::ServerTag,
        (Kind::Remote, Field::Host | Field::HostPort) => Part::Pc,
        (Kind::Socks, Field::Host | Field::HostPort) => return None,
    })
}

/// Where it listens, for an agent that asked for it (#639): an address on this computer, or the
/// server's port and none here. Never where it leads: the agent tools name no host (#444).
pub fn listens_at(f: &PortForward) -> String {
    match f.kind {
        Kind::Local => format!("it listens at localhost:{}", f.port),
        Kind::Remote => {
            format!("it listens on port {} of the server, not on {}", f.port, crate::here!())
        }
        Kind::Socks => format!("it is a SOCKS proxy at localhost:{}", f.port),
    }
}

/// What the app start turns back on (#387, setting `restorePortForwards`, off by default).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestorePlan {
    /// The forwards that were on here and are exactly as they were switched on.
    pub start: Vec<String>,
    /// The ones that were on here but changed since (a synced edit): they stay off.
    pub changed: Vec<String>,
}

/// The forwards to start again: those in `on` (`settings.portForwardsOn`, id → fingerprint) whose
/// fingerprint is still the stored one, in the list's order. Nothing when `enabled` is off. An id
/// in `on` that is no longer in the list is dropped.
pub fn restore_plan(
    on: &Value,
    forwards: &[Value],
    profiles: &[Value],
    enabled: bool,
) -> RestorePlan {
    let mut plan = RestorePlan::default();
    let Some(on) = on.as_object().filter(|_| enabled) else { return plan };
    for f in forwards {
        let Some(id) = f.get("id").and_then(Value::as_str) else { continue };
        let Some(stored) = on.get(id).and_then(Value::as_str) else { continue };
        if fingerprint(f, profiles) == stored {
            plan.start.push(id.to_owned());
        } else {
            plan.changed.push(id.to_owned());
        }
    }
    plan
}

/// ssh's line once the login went through (it prints it at `LogLevel=VERBOSE`): the forward is up.
pub fn connected(line: &str) -> bool {
    line.trim_start().starts_with("Authenticated to ")
}

/// How one run of a forward's ssh ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    pub code: i64,
    /// The last lines ssh wrote to stderr.
    pub stderr: String,
    pub ran_ms: u64,
    /// An automatic attempt (a retry, the restore at start) hit one of ssh's questions.
    pub asked: bool,
    /// It was an automatic attempt, not a switch-on by hand.
    pub automatic: bool,
    /// Its fingerprint is not the one stored when it was switched on here: a synced edit.
    pub changed: bool,
}

/// What a forward does after its ssh ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Retry {
        delay_s: u64,
        state: Reconnect,
    },
    /// It goes off, and the row says why.
    Stop(String),
}

/// After a run ended: try again on the panes' ladder (`ssh_reconnect`, its caps included), or stop.
/// A synced change and a question nobody was there to answer stop first: neither may run unasked.
/// A forward that could not listen stops too (a remote one only when switched on by hand), as does
/// a refused login (another try could lock the account).
pub fn next(state: Reconnect, ended: &Ended) -> Next {
    if ended.changed {
        return Next::Stop("Changed on another device".into());
    }
    if ended.asked {
        return Next::Stop("Needs you: switch it on".into());
    }
    if let Some(why) = forward_failed(&ended.stderr, !ended.automatic) {
        return Next::Stop(why.into());
    }
    let reason = exit_reason_from_log(&ended.stderr);
    let why = match state.on_exit(ended.code, Evidence::Log(reason), ended.ran_ms) {
        Decision::Retry { delay_s, state, .. } => return Next::Retry { delay_s, state },
        Decision::Manual(Stopped::Auth) if reason == Some(ExitReason::HostKey) => {
            return Next::Stop("Host key refused".into());
        }
        Decision::Manual(Stopped::Auth) => return Next::Stop("Login refused".into()),
        Decision::Manual(Stopped::GaveUp) => format!("Gave up after {MAX_ATTEMPTS} tries"),
        Decision::Manual(Stopped::Flapping) => "Kept dropping, stopped".to_owned(),
        Decision::Manual(Stopped::CleanExit) => "Ended".to_owned(),
    };
    // What the category alone does not say (a host that cannot be resolved, why it closed).
    Next::Stop(match last_said(&ended.stderr) {
        Some(line) => format!("{why}: {line}"),
        None => why,
    })
}

/// Why the ssh of a forward that is not tried again ended, in short.
pub fn why_ended(ended: &Ended) -> String {
    match next(Reconnect::default(), ended) {
        Next::Stop(why) => why,
        Next::Retry { .. } => {
            last_said(&ended.stderr).unwrap_or_else(|| "The connection ended".to_owned())
        }
    }
}

/// ssh's last word on stderr, for the reason in a row's tooltip: the last line that is not one
/// of `LogLevel=VERBOSE`'s running notes, cut to 160 characters. ssh relays the server's banner
/// and stderr there too, so no control or bidi character gets through.
fn last_said(stderr: &str) -> Option<String> {
    let notes = ["Authenticated to ", "Transferred: ", "Bytes per second", "Connection to port "];
    let mut lines = stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines.rfind(|l| !notes.iter().any(|n| l.starts_with(n)))?;
    Some(crate::sftp::visible_name(&line.chars().take(160).collect::<String>()))
}

/// ssh's words when `ExitOnForwardFailure` ended it: the port is taken (or not allowed).
fn forward_failed(stderr: &str, by_hand: bool) -> Option<&'static str> {
    if stderr.contains("remote port forwarding failed") {
        // After a drop (a sleep, a restart) the server may still hold the port for the old
        // session: a retry or the restore goes to the ladder, which caps it.
        return by_hand.then_some("Server port in use or not allowed");
    }
    let local = ["Could not request local forwarding", "cannot listen to port"];
    local.iter().any(|l| stderr.contains(l)).then_some("Port in use")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two forwards on one port are said, not found out: here whatever their kind, on a server
    /// only where it is the same one. A new one is offered a port nobody has.
    #[test]
    fn a_port_another_forward_has_is_named() {
        let f = |id: &str, kind: &str, port: u16, server: &str| {
            json!({"id": id, "name": format!("F {id}"), "kind": kind, "port": port,
                "ssh": {"kind": "profile", "id": server}})
        };
        let list = [f("a", "local", 5433, "p1"), f("b", "remote", 5434, "p1")];
        let twin = |new: &Value| same_port(&list, new).map(str::to_owned);
        assert_eq!(twin(&f("new", "socks", 5433, "p2")).as_deref(), Some("F a"));
        assert_eq!(twin(&f("a", "local", 5433, "p1")), None, "it is no twin of its own");
        assert_eq!(twin(&f("new", "local", 5434, "p1")), None, "that one is taken there, not here");
        assert_eq!(twin(&f("new", "remote", 5434, "p1")).as_deref(), Some("F b"));
        assert_eq!(twin(&f("new", "remote", 5434, "p2")), None, "another server");
        assert_eq!((free_port(&list, 5433), free_port(&list, 8080)), (5435, 8080));
    }

    /// Id "a1", name "DB", port 8080, ssh = profile p1; `host` and `hostPort: 5432` only with a
    /// host.
    fn forward(kind: &str, host: Option<&str>) -> Value {
        let mut v = json!({"id": "a1", "name": "DB", "kind": kind, "port": 8080,
            "ssh": {"kind": "profile", "id": "p1"}});
        if let Some(h) = host {
            v["host"] = h.into();
            v["hostPort"] = 5432.into();
        }
        v
    }

    #[test]
    fn a_target_is_a_host_name_or_a_bracketed_ipv6_and_a_port() {
        let ok = [
            ("localhost:80", "localhost:80"),
            ("db_1.internal:5432", "db_1.internal:5432"),
            ("10.0.0.9:080", "10.0.0.9:80"),
            ("[::1]:80", "[::1]:80"),
            ("[::ffff:10.0.0.1]:80", "[::ffff:10.0.0.1]:80"),
            ("h:65535", "h:65535"),
        ];
        for (raw, want) in ok {
            assert_eq!(parse_target(raw).as_deref(), Some(want), "{raw}");
        }
        let long = format!("{}:1", "a".repeat(256));
        let refused = [
            "/tmp/s",
            "db",
            "::1:80",
            "[]:80",
            "[::1]80",
            "[::g]:80",
            "db:0",
            "-oProxyCommand=x:80",
            "db :80",
            "db:80 x",
            "d\u{1}b:80",
            "db\u{3000}x:80",
            "db:+80",
            long.as_str(),
        ];
        for raw in refused {
            assert_eq!(parse_target(raw), None, "{raw}");
        }
    }

    #[test]
    fn reads_a_stored_forward_of_each_kind() {
        let local = json!({"id": "a1", "name": "DB", "kind": "local", "port": 8080, "host": "db",
            "hostPort": 5432, "ssh": {"kind": "profile", "id": "p1"}});
        let f = parse(&local).unwrap();
        let got = (f.kind, f.port, f.host.as_deref(), f.host_port);
        assert_eq!(got, (Kind::Local, 8080, Some("db"), Some(5432)));
        assert_eq!(to_json(&f), local);
        let socks = json!({"id": "a2", "name": "S", "kind": "socks", "port": 1080,
            "ssh": {"kind": "config-host", "host": "core"}});
        let s = parse(&socks).unwrap();
        assert_eq!(s.host, None);
        assert_eq!(to_json(&s), socks);
        let v6 = json!({"id": "a3", "name": "R", "kind": "remote", "port": 9000, "host": "[::1]",
            "hostPort": 3000, "ssh": {"kind": "profile", "id": "p1"}});
        assert_eq!(parse(&v6).unwrap().host.as_deref(), Some("[::1]"));
    }

    /// #701: the forward `add_port_forward` points to instead of a card.
    #[test]
    fn a_forward_that_does_the_same_is_found_whatever_names_its_loopback() {
        let stored = [
            json!({"id": "a1", "name": "Plausible", "kind": "local", "port": 8000,
                "host": "localhost", "hostPort": 8000, "ssh": {"kind": "profile", "id": "p1"}}),
            json!({"id": "a2", "name": "Hook", "kind": "remote", "port": 9000,
                "host": "localhost", "hostPort": 3000, "ssh": {"kind": "profile", "id": "p1"}}),
            json!({"id": "a3", "name": "Proxy", "kind": "socks", "port": 1080,
                "ssh": {"kind": "profile", "id": "p1"}}),
        ];
        let ask = |kind: Kind, port: u16, target: Option<(&str, u16)>, server: &str| PortForward {
            id: "new".into(),
            name: "New".into(),
            kind,
            port,
            host: target.map(|(h, _)| h.to_owned()),
            host_port: target.map(|(_, p)| p),
            ssh: SshRef::Profile { id: server.into() },
        };
        let found = |f: PortForward| same_job(&stored, &f).and_then(|v| v["name"].as_str());
        // Another name for the loopback, another port here: the same.
        let local = |port, host, host_port, server| {
            found(ask(Kind::Local, port, Some((host, host_port)), server))
        };
        assert_eq!(local(8000, "127.0.0.1", 8000, "p1"), Some("Plausible"));
        assert_eq!(local(8001, "[::1]", 8000, "p1"), Some("Plausible"));
        assert_eq!(local(8000, "LocalHost", 8000, "p1"), Some("Plausible"));
        // Another target, target port or server: not.
        assert_eq!(local(8000, "localhost", 8080, "p1"), None);
        assert_eq!(local(8000, "db.internal", 8000, "p1"), None);
        assert_eq!(local(8000, "localhost", 8000, "p2"), None);
        // Remote: the server's port counts as well; another way never matches.
        let remote = |port, host| found(ask(Kind::Remote, port, Some((host, 3000)), "p1"));
        assert_eq!(remote(9000, "127.0.0.1"), Some("Hook"));
        assert_eq!(remote(9001, "localhost"), None);
        assert_eq!(found(ask(Kind::Remote, 8000, Some(("localhost", 8000)), "p1")), None);
        // SOCKS: any one through the same server.
        assert_eq!(found(ask(Kind::Socks, 1081, None, "p1")), Some("Proxy"));
        assert_eq!(found(ask(Kind::Socks, 1080, None, "p2")), None);
    }

    #[test]
    fn refuses_what_it_does_not_run() {
        let ok = forward("local", Some("db"));
        assert!(parse(&ok).is_ok());
        let bad = [
            ("port", json!("8080")),
            ("port", json!(0)),
            ("port", json!(65536)),
            ("port", json!(80.5)),
            ("hostPort", json!(null)),
            ("host", json!("-oProxyCommand=x")),
            ("host", json!("db x")),
            ("host", json!("::1")),
            ("kind", json!("dynamic")),
            ("id", json!("../x")),
            ("id", json!("")),
            ("name", json!("")),
            ("name", json!("a\u{1}b")),
            ("name", json!(7)),
            ("ssh", json!({"kind": "adhoc", "host": "h"})),
            ("ssh", json!({"kind": "profile"})),
            ("ssh", json!("p1")),
        ];
        for (key, value) in bad {
            let mut v = ok.clone();
            v[key] = value.clone();
            assert!(parse(&v).is_err(), "{key}: {value}");
        }
        let socks_with_target = json!({"kind": "socks"});
        let mut v = ok.clone();
        v["kind"] = socks_with_target["kind"].clone();
        assert_eq!(parse(&v), Err("SOCKS has no target".into()));
        assert!(parse(&json!("a1")).is_err());
        let long = "x".repeat(81);
        assert_eq!(parse(&json!({"id": "a", "name": long})), Err("Name is too long".into()));
    }

    #[test]
    fn the_list_is_a_bounded_list_or_nothing() {
        let many: Vec<Value> = (0..60).map(|i| json!({"id": format!("f{i}")})).collect();
        assert_eq!(list(&json!({"portForwards": many})).len(), MAX_FORWARDS);
        assert!(list(&json!({"portForwards": "x"})).is_empty());
        assert!(list(&json!({})).is_empty());
    }

    #[test]
    fn a_save_or_delete_keeps_the_entries_past_the_shown_fifty() {
        let mut all: Vec<Value> = (0..60).map(|i| json!({"id": format!("f{i}")})).collect();
        all[3] = forward("local", Some("db"));
        let settings = json!({"portForwards": all});
        let settings = settings.as_object().unwrap();
        let mut f = parse(&all[3]).unwrap();
        f.name = "Renamed".into();
        let out = saved(settings, &f).unwrap();
        assert_eq!(out.len(), 60);
        assert_eq!(out[3]["name"], "Renamed");
        assert_eq!(out[59], all[59]);
        // A new one has no room past the limit: it would be the 61st, never shown.
        f.id = "new1".into();
        assert_eq!(saved(settings, &f), None);
        let out = deleted(settings, "f10");
        assert_eq!(out.len(), 59);
        assert_eq!(out[58], all[59]);
        // Below the limit a new one goes last; nothing stored is a list of one.
        let few = json!({"portForwards": [all[0].clone()]});
        assert_eq!(saved(few.as_object().unwrap(), &f).unwrap()[1]["id"], "new1");
        assert_eq!(saved(&Map::new(), &f).map(|l| l.len()), Some(1));
        assert_eq!(full_text(), "At most 50 forwards");
    }

    #[test]
    fn each_kind_gets_its_one_flag_bound_as_the_spec_says() {
        let profiles = [json!({"id": "p1", "name": "prod", "host": "h.example", "user": "ops",
            "port": 2222, "passwordEnc": "v10x"})];
        let f = |kind: &str, host: Option<&str>| parse(&forward(kind, host)).unwrap();
        let local = spawn(&f("local", Some("db")), &profiles, &|_| false).unwrap();
        let args = local.args.join(" ");
        assert!(args.starts_with("-N -T"), "{args}");
        assert!(args.contains("-o ExitOnForwardFailure=yes"), "{args}");
        assert!(args.contains("-o LogLevel=VERBOSE"), "{args}");
        assert!(args.contains("-o ControlMaster=no -o ControlPath=none"), "{args}");
        assert!(args.contains("-L localhost:8080:db:5432"), "{args}");
        assert!(args.ends_with("-p 2222 ops@h.example"), "{args}");
        assert_eq!(local.password_enc.as_deref(), Some("v10x"));
        assert_eq!(local.label, "prod");
        let remote = spawn(&f("remote", Some("localhost")), &profiles, &|_| false).unwrap();
        assert!(remote.args.join(" ").contains("-R 8080:localhost:5432"));
        let socks = spawn(&f("socks", None), &profiles, &|_| false).unwrap();
        assert!(socks.args.join(" ").contains("-D localhost:8080"));
        // The forward's spec is one argv element after its flag.
        let a = &local.args;
        assert_eq!(a[a.iter().position(|x| x == "-L").unwrap() + 1], "localhost:8080:db:5432");
        // A profile that is gone, or breaks the field rule, does not spawn.
        assert_eq!(spawn(&f("local", Some("db")), &[], &|_| false), Err(NO_PROFILE.into()));
        let bad = [json!({"id": "p1", "host": "-oProxyCommand=x"})];
        assert!(spawn(&f("local", Some("db")), &bad, &|_| false).is_err());
        // A config host: the forward before the host, the host last.
        let mut on_host = forward("socks", None);
        on_host["ssh"] = json!({"kind": "config-host", "host": "core"});
        let spawned = spawn(&parse(&on_host).unwrap(), &[], &|_| false).unwrap();
        assert!(spawned.args.join(" ").ends_with("-D localhost:8080 core"));
        on_host["ssh"]["host"] = "h$(id)".into();
        assert!(spawn(&parse(&on_host).unwrap(), &[], &|_| false).is_err());
    }

    #[test]
    fn a_remote_forward_to_localhost_goes_to_the_loopback_that_listens() {
        let profiles = [json!({"id": "p1", "host": "h.example", "user": "ops"})];
        let pinned = |kind: &str, host: &str, open: &[SocketAddr]| {
            let f = parse(&forward(kind, Some(host))).unwrap();
            let mut args = spawn(&f, &profiles, &|_| false).unwrap().args;
            pin_localhost(&f, &mut args, |a| open.contains(&a));
            let at = args.iter().position(|x| x == "-R" || x == "-L").unwrap();
            args[at + 1].clone()
        };
        let v4: SocketAddr = "127.0.0.1:5432".parse().unwrap();
        let v6: SocketAddr = "[::1]:5432".parse().unwrap();
        assert_eq!(pinned("remote", "localhost", &[v4]), "8080:127.0.0.1:5432");
        assert_eq!(pinned("remote", "LocalHost", &[v6]), "8080:[::1]:5432");
        assert_eq!(pinned("remote", "localhost", &[v4, v6]), "8080:127.0.0.1:5432");
        // Nothing listens yet: IPv4, where most servers listen.
        assert_eq!(pinned("remote", "localhost", &[]), "8080:127.0.0.1:5432");
        // Another target, or a forward whose target is resolved on the server, stays as typed.
        assert_eq!(pinned("remote", "db", &[v6]), "8080:db:5432");
        assert_eq!(pinned("local", "localhost", &[v6]), "localhost:8080:localhost:5432");
    }

    #[test]
    fn the_fingerprint_follows_the_ssh_profiles_connection_but_not_its_name() {
        let p = json!({"id": "p1", "name": "prod", "host": "h", "user": "ops", "passwordEnc": "a"});
        let f = forward("local", Some("db"));
        let base = fingerprint(&f, std::slice::from_ref(&p));
        for (k, v) in [("name", json!("renamed")), ("passwordEnc", json!("b"))] {
            let mut q = p.clone();
            q[k] = v;
            assert_eq!(fingerprint(&f, &[q]), base, "{k}");
        }
        let moved = [
            ("host", json!("evil")),
            ("port", json!(2200)),
            ("user", json!("root")),
            ("identityFile", json!("~/.ssh/x")),
            ("extraOptions", json!(["ProxyJump=j"])),
        ];
        for (k, v) in moved {
            let mut q = p.clone();
            q[k] = v;
            assert_ne!(fingerprint(&f, &[q]), base, "{k}");
        }
        let mut renamed = f.clone();
        renamed["name"] = json!("other");
        assert_eq!(fingerprint(&renamed, std::slice::from_ref(&p)), base);
        let mut remote = f.clone();
        remote["kind"] = json!("remote");
        assert_ne!(fingerprint(&remote, &[p]), base);
    }

    fn ended(code: i64, stderr: &str, ran_ms: u64) -> Ended {
        Ended {
            code,
            stderr: stderr.into(),
            ran_ms,
            asked: false,
            automatic: false,
            changed: false,
        }
    }

    #[test]
    fn a_dropped_or_unreachable_forward_retries_with_the_panes_caps() {
        let refused = "ssh: connect to host h port 22: Connection refused";
        let Next::Retry { delay_s, state } = next(Reconnect::default(), &ended(255, refused, 500))
        else {
            panic!("a refused connection is tried again");
        };
        assert_eq!((delay_s, state.attempts), (2, 1));
        let mut s = Reconnect::default();
        for _ in 0..10 {
            match next(s, &ended(255, refused, 500)) {
                Next::Retry { state, .. } => s = state,
                stop => panic!("stopped early: {stop:?}"),
            }
        }
        let last = next(s, &ended(255, refused, 500));
        assert!(matches!(&last, Next::Stop(m) if m.contains("10")), "{last:?}");
    }

    #[test]
    fn what_a_retry_cannot_fix_stops_at_once() {
        let taken = [
            "bind [127.0.0.1]:8080: Address already in use",
            "channel_setup_fwd_listener_tcpip: cannot listen to port: 8080",
            "Could not request local forwarding.",
        ]
        .join("\r\n");
        let remote = "Error: remote port forwarding failed for listen port 9000";
        let cases = [
            ("ops@h: Permission denied (publickey,password).", "Login refused"),
            ("Host key verification failed.", "Host key refused"),
            (taken.as_str(), "Port in use"),
            (remote, "Server port in use or not allowed"),
        ];
        for (stderr, want) in cases {
            let got = next(Reconnect::default(), &ended(255, stderr, 900));
            assert_eq!(got, Next::Stop(want.into()), "{stderr}");
        }
    }

    #[test]
    fn a_remote_port_the_server_still_holds_after_a_drop_goes_to_the_ladder() {
        let remote = "Error: remote port forwarding failed for listen port 9000";
        let automatic = |stderr: &str| Ended { automatic: true, ..ended(255, stderr, 400) };
        // The restore at start (a fresh ladder) counts too: the server may hold it from before.
        let restored = next(Reconnect::default(), &automatic(remote));
        assert!(matches!(restored, Next::Retry { .. }), "{restored:?}");
        let after_drop = Reconnect { attempts: 1, reconnects: 1 };
        let mut s = after_drop;
        let mut last = None;
        for _ in 0..MAX_ATTEMPTS + 2 {
            match next(s, &automatic(remote)) {
                Next::Retry { state, .. } => s = state,
                stop => {
                    last = Some(stop);
                    break;
                }
            }
        }
        let want = format!("Gave up after {MAX_ATTEMPTS} tries: {remote}");
        assert_eq!(last, Some(Next::Stop(want)));
        // A local port taken on a retry is still taken: nothing held it for the old session.
        let local = automatic("Could not request local forwarding.");
        assert_eq!(next(after_drop, &local), Next::Stop("Port in use".into()));
        // Switched on by hand, it says so at once.
        let by_hand = next(Reconnect::default(), &ended(255, remote, 400));
        assert_eq!(by_hand, Next::Stop("Server port in use or not allowed".into()));
    }

    #[test]
    fn a_stop_names_sshs_last_word_but_not_its_running_notes() {
        let stderr = [
            "Authenticated to h ([10.0.0.1]:22) using \"publickey\".",
            "Connection to h closed by remote host.",
            "Transferred: sent 2, received 3 bytes, in 1.0 seconds",
        ]
        .join("\n");
        let got = next(Reconnect::default(), &ended(0, &stderr, 90_000));
        assert_eq!(got, Next::Stop("Ended: Connection to h closed by remote host.".into()));
        assert_eq!(next(Reconnect::default(), &ended(0, "", 9)), Next::Stop("Ended".into()));
        // The server's stderr, relayed by ssh: nothing in it can hide or reorder text.
        let relayed = ended(0, "bad\x1b[31m\u{202e} end", 90_000);
        let got = next(Reconnect::default(), &relayed);
        assert_eq!(got, Next::Stop("Ended: bad\u{241b}[31m\\u{202E} end".into()));
    }

    #[test]
    fn an_automatic_attempt_without_askpass_asks_nothing() {
        let args = no_questions(vec!["-N".into(), "h".into()]);
        assert_eq!(args, ["-o", "BatchMode=yes", "-N", "h"]);
        assert_eq!(stopped_line("DB", "Login refused"), "DB is off: Login refused");
    }

    #[test]
    fn a_question_in_an_automatic_attempt_stops_it() {
        let e = Ended { asked: true, ..ended(255, "", 300) };
        assert_eq!(next(Reconnect::default(), &e), Next::Stop("Needs you: switch it on".into()));
    }

    #[test]
    fn a_changed_fingerprint_never_retries() {
        let e = Ended { changed: true, ..ended(255, "Connection reset by peer", 600_000) };
        assert_eq!(next(Reconnect::default(), &e), Next::Stop("Changed on another device".into()));
    }

    #[test]
    fn only_sshs_login_line_counts_as_connected() {
        assert!(connected("Authenticated to h.example ([10.0.0.1]:22) using \"publickey\"."));
        assert!(!connected("debug1: Authenticating to h.example:22 as 'ops'"));
    }

    /// Task 2's `forward` with id `id`, kind `kind`.
    fn forward_id(id: &str, kind: &str) -> Value {
        let mut v = forward(kind, Some("localhost"));
        v["id"] = id.into();
        v
    }

    #[test]
    fn restore_starts_only_unchanged_forwards_and_only_when_asked_to() {
        let p = json!({"id": "p1", "host": "h"});
        let (a, b) = (forward_id("a1", "local"), forward_id("b2", "remote"));
        let fp = fingerprint(&a, std::slice::from_ref(&p));
        let on = json!({"a1": fp, "b2": "stale", "gone": "x"});
        let both = [a, b];
        let plan = restore_plan(&on, &both, std::slice::from_ref(&p), true);
        assert_eq!(plan.start, ["a1"]);
        assert_eq!(plan.changed, ["b2"]);
        let off = restore_plan(&on, &both, std::slice::from_ref(&p), false);
        assert_eq!(off, RestorePlan::default());
        assert_eq!(restore_plan(&json!(null), &both, &[p], true), RestorePlan::default());
    }

    #[test]
    fn the_texts_say_what_happens() {
        let l = parse(&forward("local", Some("db"))).unwrap();
        assert_eq!(summary(&l), "8080 \u{2192} db:5432");
        let want = "Open localhost:8080 here \u{2192} reaches db:5432 as prod sees it.";
        assert_eq!(sentence(&l, "prod"), want);
        // #690: a target on the server itself is named as such.
        let here = parse(&forward("local", Some("127.0.0.1"))).unwrap();
        let want = "Open localhost:8080 here \u{2192} reaches port 5432 on prod itself.";
        assert_eq!(sentence(&here, "prod"), want);
        let r = parse(&forward("remote", Some("localhost"))).unwrap();
        assert_eq!(summary(&r), "Server 8080 \u{2192} localhost:5432");
        let want =
            concat!("Port 8080 on prod \u{2192} reaches localhost:5432 on ", crate::here!(), ".");
        assert_eq!(sentence(&r, "prod"), want);
        // #690: a Remote target on another machine is reached as this PC sees it.
        let nas = parse(&forward("remote", Some("192.168.1.20"))).unwrap();
        let want = concat!(
            "Port 8080 on prod \u{2192} reaches 192.168.1.20:5432 as ",
            crate::here!(),
            " sees it."
        );
        assert_eq!(sentence(&nas, "prod"), want);
        let s = parse(&forward("socks", None)).unwrap();
        assert_eq!(summary(&s), "SOCKS 8080");
        let want = "Set a SOCKS proxy to localhost:8080 \u{2192} browse as prod.";
        assert_eq!(sentence(&s, "prod"), want);
        // #639: what an agent hears; only local and SOCKS listen on this computer, and no
        // target's host is named.
        assert_eq!(listens_at(&l), "it listens at localhost:8080");
        let want = concat!("it listens on port 8080 of the server, not on ", crate::here!());
        assert_eq!(listens_at(&r), want);
        assert_eq!(listens_at(&s), "it is a SOCKS proxy at localhost:8080");
        assert!(![&l, &r, &s].iter().any(|f| listens_at(f).contains("5432")), "a target");
    }

    /// #690: a port hangs under the machine it lives on; a target past the server is a machine of
    /// its own; what cannot be reached directly is the tag the tunnel stands in for.
    #[test]
    fn the_picture_hangs_each_port_under_its_machine() {
        for host in ["127.0.0.1", "localhost", "LOCALHOST", " ::1 ", "[::1]", ""] {
            let s = scene(Kind::Local, "8000", host, "8000");
            assert_eq!(s.pc_tag, "localhost:8000", "{host:?}");
            assert!(s.server_tag.is_some() && s.third.is_none(), "{host:?}");
            assert_eq!((s.blocked, s.towards_pc), (Some(Part::Pc), false), "{host:?}");
        }
        let tag = |host: &str| scene(Kind::Local, "8000", host, "80").server_tag;
        assert_eq!(tag("127.0.0.1").as_deref(), Some("127.0.0.1:80"));
        assert_eq!(tag("::1").as_deref(), Some("[::1]:80"));
        assert_eq!(tag("").as_deref(), Some("localhost:80"));

        let db = scene(Kind::Local, "8080", "db", "5432");
        let third = Third { name: "db".into(), tag: "port 5432".into(), internet: false };
        assert_eq!((db.server_tag, db.third), (None, Some(third)));
        assert_eq!(db.blocked, Some(Part::Pc));

        let r = scene(Kind::Remote, "9000", "", "3000");
        assert_eq!(r.pc_tag, "localhost:3000");
        assert_eq!(r.server_tag.as_deref(), Some("localhost:9000"));
        assert_eq!((r.third, r.blocked, r.towards_pc), (None, Some(Part::ServerTag), true));

        let s = scene(Kind::Socks, "1080", "", "");
        let third = s.third.as_ref().map(|t| (t.name.as_str(), t.tag.as_str(), t.internet));
        assert_eq!(third, Some(("Internet", "any address", true)));
        assert_eq!((s.pc_tag.as_str(), s.server_tag, s.blocked), ("localhost:1080", None, None));

        // Half typed: an empty port shows as one still missing.
        assert_eq!(scene(Kind::Local, " ", "db", "").pc_tag, "localhost:?");
        assert_eq!(scene(Kind::Local, "1", "db", "").third.map(|t| t.tag), Some("port ?".into()));
    }

    #[test]
    fn a_field_lights_the_part_of_the_picture_it_belongs_to() {
        assert_eq!(part_of(Kind::Local, Field::Port, "db"), Some(Part::Pc));
        assert_eq!(part_of(Kind::Local, Field::Server, "db"), Some(Part::Server));
        assert_eq!(part_of(Kind::Local, Field::Host, "db"), Some(Part::Third));
        assert_eq!(part_of(Kind::Local, Field::HostPort, "127.0.0.1"), Some(Part::ServerTag));
        assert_eq!(part_of(Kind::Remote, Field::Host, "localhost"), Some(Part::Pc));
        assert_eq!(part_of(Kind::Remote, Field::Port, "localhost"), Some(Part::ServerTag));
        assert_eq!(part_of(Kind::Remote, Field::Server, "localhost"), Some(Part::Server));
        assert_eq!(part_of(Kind::Socks, Field::Port, ""), Some(Part::Pc));
        assert_eq!(part_of(Kind::Socks, Field::Host, ""), None);
    }
}
