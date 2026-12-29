//! SSH panes: the system `ssh` in the pane's pty, no SSH library. Destinations
//! (`[user@]host[:port]`, the one parser for that text), profiles on the config's own JSON, the one
//! field rule every sink that spawns ssh applies, the argv, the tmux keep-alive wrapper,
//! `~/.ssh/config` aliases and groups.

use crate::js::{js_space, js_truthy};
use crate::names::{
    HOST_DIR, NOTE_PREFIX, NOTE_VAR, OLD_TMUX_PREFIX, TMUX_NOTE, TMUX_PREFIX, TMUX_STATE,
};
use crate::picker::ssh_key;
use crate::server_place::{folder_ok, sh_command};
use crate::ssh_options;
use crate::workspace_about::There;
use serde_json::{Map, Value, json};

/// What a pane connects to. An ad-hoc destination typed into the picker carries connection data
/// (it rides a saved layout or workspace too), so it is checked again at every spawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshRef {
    Profile { id: String },
    ConfigHost { host: String },
    Adhoc(Destination),
}

impl SshRef {
    /// A leaf's `ssh` as it is stored (`{kind, id}`, `{kind, host}`, `{kind: "adhoc", host, user?,
    /// port?}`). `None` for any other shape: the pane then refuses ([`ref_refusal`]), it never
    /// falls back to a local shell. An ad-hoc one: a set user is a non-empty text, a set port an
    /// integer 1-65535; the field rule comes at the spawn ([`resolve_spawn`]).
    pub fn from_json(v: &Value) -> Option<SshRef> {
        let text = |key: &str| v.get(key)?.as_str().map(str::to_owned);
        match v.get("kind")?.as_str()? {
            "profile" => Some(SshRef::Profile { id: text("id")? }),
            "config-host" => Some(SshRef::ConfigHost { host: text("host")? }),
            "adhoc" => {
                let host = text("host").filter(|h| !h.is_empty())?;
                let user = match v.get("user") {
                    None => None,
                    Some(u) => Some(u.as_str().filter(|u| !u.is_empty())?.to_owned()),
                };
                let port = match v.get("port") {
                    None => None,
                    Some(p) => Some(u16::try_from(p.as_u64()?).ok().filter(|&p| p != 0)?),
                };
                Some(SshRef::Adhoc(Destination { host, user, port }))
            }
            _ => None,
        }
    }

    /// What [`Self::from_json`] reads.
    pub fn to_json(&self) -> Value {
        match self {
            SshRef::Profile { id } => json!({"kind": "profile", "id": id}),
            SshRef::ConfigHost { host } => json!({"kind": "config-host", "host": host}),
            SshRef::Adhoc(to) => {
                let mut out = json!({"kind": "adhoc", "host": to.host});
                if let Some(user) = &to.user {
                    out["user"] = user.as_str().into();
                }
                if let Some(port) = to.port {
                    out["port"] = port.into();
                }
                out
            }
        }
    }
}

/// Why a leaf's `ssh` that [`SshRef::from_json`] cannot read does not connect: an ad-hoc one in the
/// ad-hoc words, anything else as a profile that is gone.
pub fn ref_refusal(v: &Value) -> String {
    if v.get("kind").and_then(Value::as_str) == Some("adhoc") {
        ADHOC_REFUSAL.into()
    } else {
        NO_PROFILE.into()
    }
}

/// Where an ssh connects to: what a profile names, or what `@user@host:port` typed into the
/// picker names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
}

impl Destination {
    /// `user@host:port`, parts left out when unset: what [`parse_destination`] reads back. An
    /// IPv6 host with a port is bracketed the way ssh prints it, `[::1]:2222`.
    pub fn text(&self) -> String {
        let user = self.user.as_deref().filter(|u| !u.is_empty());
        let user = user.map_or(String::new(), |u| format!("{u}@"));
        // Port 0 (a hand-edited profile) counts as none, as in JavaScript.
        let port = self.port.filter(|&p| p != 0);
        let host = match port {
            Some(_) if self.host.contains(':') => format!("[{}]", self.host),
            _ => self.host.clone(),
        };
        let port = port.map_or(String::new(), |p| format!(":{p}"));
        format!("{user}{host}{port}")
    }
}

/// One destination, `[user@]host[:port]`, where `host` may be a bracketed IPv6 literal
/// (`[2001:db8::1]:22`) or a bare one (several colons, no port). `None` for anything else: an
/// explicit `:x` that is no port, an unclosed bracket, whitespace or a control character, or a
/// host or user that ssh would read as an option (`-oProxyCommand=…`).
pub fn parse_destination(dest: &str) -> Option<Destination> {
    // A control character is below 32, or DEL.
    if dest.chars().any(|c| js_space(c) || c.is_ascii_control()) {
        return None;
    }
    // `user@x@host` keeps the last `@` as the separator, as ssh does.
    let (user, rest) = match dest.rfind('@') {
        Some(at) => (Some(&dest[..at]), &dest[at + 1..]),
        None => (None, dest),
    };
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let close = inner.find(']')?;
        let tail = &inner[close + 1..];
        let port = match tail.strip_prefix(':') {
            Some(p) => Some(parse_port(p)?),
            None if tail.is_empty() => None,
            None => return None,
        };
        (&inner[..close], port)
    } else {
        // A bare IPv6 address has several colons and no port; only a single colon is a port.
        match rest.rfind(':') {
            Some(colon) if rest.find(':') == Some(colon) => {
                (&rest[..colon], Some(parse_port(&rest[colon + 1..])?))
            }
            _ => (rest, None),
        }
    };
    if host.is_empty() || host.starts_with('-') || user.is_some_and(|u| u.starts_with('-')) {
        return None;
    }
    let user = user.filter(|u| !u.is_empty()).map(str::to_string);
    Some(Destination { host: host.to_string(), user, port })
}

/// Longer than any DNS name (253) or IPv6 literal; a user name is far shorter still.
const ADHOC_FIELD_MAX: usize = 255;

/// What OpenSSH 9.6 refuses in a host on its command line (`valid_hostname`, CVE-2023-51385):
/// ssh writes the host into the ProxyCommand it builds for `ProxyJump` (or a `%h` in the user's
/// ssh_config), which `/bin/sh` runs. An older client takes them, so the field rule refuses them.
const HOST_SHELL: &str = "'`\"$\\;&<>|(){}";

/// The same for a user (`valid_ruser`): `$` and `\` stay, a Windows account is `DOMAIN\user`.
const USER_SHELL: &str = "'`\";&<>|(){}";

/// Whether `host` holds a character OpenSSH 9.6 refuses in a host: one of [`HOST_SHELL`],
/// whitespace or a control character.
pub fn shell_host(host: &str) -> bool {
    host.chars().any(|c| HOST_SHELL.contains(c) || js_space(c) || c.is_ascii_control())
}

/// Whether main would connect to an ad-hoc destination: host and user within 255 UTF-16 units, and
/// the profile field rule — no leading `-`, no control character, no whitespace or shell character
/// in the host, a user with plain spaces between words only and no `"` (Windows' argv flattening
/// splits a quoted element at its spaces). Nothing is repaired: a repaired destination is a
/// different host than the one typed.
pub fn adhoc_allowed(d: &Destination) -> bool {
    let len = |s: &str| s.encode_utf16().count();
    let host_ok = (1..=ADHOC_FIELD_MAX).contains(&len(&d.host))
        && !d.host.starts_with('-')
        && !shell_host(&d.host);
    let user_ok = d.user.as_deref().is_none_or(|u| {
        (1..=ADHOC_FIELD_MAX).contains(&len(u))
            && !u.starts_with('-')
            && !u.chars().any(|c| c.is_ascii_control())
            && user_problem(u).is_none()
    });
    host_ok && user_ok && d.port != Some(0)
}

/// The user's own part of the field rule (#1049), as the words a form shows: a Windows account
/// is often "John Doe", so plain spaces between words are fine; a `"`, a `-` after a space, a
/// space at either end, any other whitespace and a shell character ([`USER_SHELL`]) are not.
pub fn user_problem(user: &str) -> Option<&'static str> {
    if user.contains('"') {
        return Some("User must not contain quotes");
    }
    // OpenSSH also refuses a `\` at the end: in a quoted `%r` it would escape the closing quote.
    if user.chars().any(|c| USER_SHELL.contains(c)) || user.ends_with('\\') {
        return Some("User must not contain shell characters");
    }
    if user.contains(" -") {
        return Some("User must not have \"-\" after a space");
    }
    let odd_space = user.chars().any(|c| js_space(c) && c != ' ');
    if odd_space || user.starts_with(' ') || user.ends_with(' ') {
        return Some("User: plain spaces between words only");
    }
    None
}

/// A port is only a port when it is 1-65535, in bare digits.
pub(crate) fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok().filter(|&p| p >= 1)
}

/// A string field of a profile; `None` for anything else.
fn field<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

/// A string field that is set: `""` is unset too.
fn set<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    field(p, key).filter(|s| !s.is_empty())
}

/// Why a profile's host, user, key path or extra options would hand ssh something it misreads
/// (#1042, #1049, #1283, #851), in the words a form shows; `None` when they are fine. The one rule
/// for every sink that spawns ssh and for the form that saves a profile: a profile can also arrive
/// by sync from an older client without the rule, so it is checked again at every spawn.
/// - No leading `-` (ssh would read an option: `-oProxyCommand=…`), no control character.
/// - No whitespace in the host. A user may hold plain spaces between words (a Windows account
///   "John Doe"), but no `"` (Windows flattens the argv and splits a quoted element at spaces).
/// - No shell character in the host or user ([`HOST_SHELL`], [`USER_SHELL`]).
/// - No `"` in the key path, for the same reason (#1283).
/// - Extra options only from the allowlist ([`ssh_options`]).
pub fn field_error(p: &Value) -> Option<String> {
    let text = |k: &str| p.get(k).is_none_or(|v| v.is_string() || v.is_null());
    if !(text("host") && text("user") && text("identityFile")) {
        return Some("Host, user and key path must be text".into());
    }
    let (host, user, key) = (field(p, "host"), field(p, "user"), field(p, "identityFile"));
    let all = [host, user, key];
    if key.is_some_and(|k| k.contains('"')) {
        return Some("Key path must not contain quotes".into());
    }
    if key.is_some_and(network_key) {
        return Some("Key path must be on this device".into());
    }
    if all.iter().flatten().any(|v| v.starts_with('-')) {
        return Some("Values must not start with \"-\"".into());
    }
    if all.iter().flatten().any(|v| v.chars().any(|c| c.is_ascii_control())) {
        return Some("Values must not contain control characters".into());
    }
    if let Some(problem) = login_problem(host.unwrap_or_default(), user.unwrap_or_default()) {
        return Some(problem.into());
    }
    // What ssh logs in with (#740): an `ssh://` address's user is decoded first, so `%60` there
    // is a backtick by then. The same rules on that, and an address stays allowed; one this cannot
    // read as ssh does is refused whole.
    if crate::agent_tools::unread_address(p) {
        return Some("The ssh:// address must be user@host:port".into());
    }
    let (host, user, _) = crate::agent_tools::ssh_login(p);
    let decoded = [host.as_str(), user.as_str()];
    let problem = if decoded.iter().any(|v| v.starts_with('-')) {
        Some("Values must not start with \"-\"")
    } else if decoded.iter().any(|v| v.chars().any(|c| c.is_ascii_control())) {
        Some("Values must not contain control characters")
    } else {
        login_problem(&host, &user)
    };
    if let Some(problem) = problem {
        // Only an address is decoded; elsewhere this is the split of `user@host` ssh makes.
        let address = crate::agent_tools::ssh_dest(p).starts_with("ssh://");
        return Some(if address { format!("{problem} once decoded") } else { problem.into() });
    }
    ssh_options::list_problem(p.get("extraOptions"))
}

/// The host's and the user's own part of [`field_error`]: what each may hold.
fn login_problem(host: &str, user: &str) -> Option<&'static str> {
    if host.chars().any(js_space) {
        return Some("Host must not contain spaces");
    }
    if shell_host(host) {
        return Some("Host must not contain shell characters");
    }
    (!user.is_empty()).then(|| user_problem(user)).flatten()
}

/// Whether a profile breaks the field rule ([`field_error`]).
pub fn unsafe_fields(p: &Value) -> bool {
    field_error(p).is_some()
}

/// What decides where a profile's ssh connects and as whom: its host, port, user, key and extra
/// options; not its name or stored password. What was agreed to for a profile holds while this
/// stays the same (a port forward, #387; an agent's commands, #402).
pub fn connection_of(p: &Value) -> Value {
    json!([
        p.get("host"),
        p.get("port"),
        p.get("user"),
        p.get("identityFile"),
        p.get("extraOptions")
    ])
}

/// The [`profile_destination`] of a profile that connects as `connection` ([`connection_of`]) says.
pub fn destination_of(connection: &Value) -> String {
    let [host, port, user] = [0, 1, 2].map(|at| connection.get(at));
    profile_destination(&json!({"host": host, "port": port, "user": user}))
}

/// `settings.sshKeyFiles`: profile id → the key file this device connects with (#569), `""` for
/// none on this device. A key file lives on one device, so this is device-local (never synced); the
/// profile's own `identityFile` is the synced one.
pub const DEVICE_KEYS: &str = "sshKeyFiles";

/// Profile `p` as this device connects with it: its key file this device's own ([`DEVICE_KEYS`]
/// in `settings`, none for `""`) where it has an entry, else the synced one. Every ssh started
/// from a profile, and what was agreed to for it ([`connection_of`]), takes it from here; Settings
/// saves the synced profile.
pub fn with_device_key(p: &Value, settings: Option<&Value>) -> Value {
    let mut p = p.clone();
    let key = field(&p, "id").and_then(|id| settings?.get(DEVICE_KEYS)?.get(id)?.as_str());
    if let (Some(key), Some(fields)) = (key, p.as_object_mut()) {
        match key {
            "" => fields.shift_remove("identityFile"),
            key => fields.insert("identityFile".into(), key.into()),
        };
    }
    p
}

/// Sets this device's key file for profile `id` in `config` ([`DEVICE_KEYS`]): `Some("")` is none
/// on this device, `None` removes the entry (the synced one counts again).
pub fn set_device_key(config: &mut Map<String, Value>, id: &str, key: Option<&str>) {
    let Some(settings) = config.get_mut("settings").and_then(Value::as_object_mut) else { return };
    match key {
        Some(key) => {
            let keys = settings.entry(DEVICE_KEYS).or_insert_with(|| json!({}));
            if !keys.is_object() {
                *keys = json!({});
            }
            keys[id] = key.into();
        }
        None => {
            if let Some(keys) = settings.get_mut(DEVICE_KEYS).and_then(Value::as_object_mut) {
                keys.shift_remove(id);
            }
        }
    }
}

/// The keep-alive probes every spawn carries (#107): without them a NAT or firewall drops an idle
/// connection's mapping and the pane looks alive but is dead.
pub const KEEPALIVE_ARGS: [&str; 4] =
    ["-o", "ServerAliveInterval=30", "-o", "ServerAliveCountMax=3"];

/// A host that accepts the connection but never speaks: given up after this. It covers the TCP
/// connect and ssh's banner, not the questions after it. After the profile's own options, so a
/// `ConnectTimeout` of the user's wins. For the connections without a terminal (SFTP, forwards).
pub const CONNECT_TIMEOUT: [&str; 2] = ["-o", "ConnectTimeout=15"];

/// The argv for the system ssh (without the program), destination last. A profile's own options
/// come first, since OpenSSH keeps the first value it gets (a user's ServerAliveInterval beats
/// Trunkr's), then `defaults`, then what the fields say. `IdentitiesOnly` only with a key file
/// that is on this device (`key_exists`): without it ssh offers every agent key first and a server
/// at MaxAuthTries cuts the connection; with the file missing here it would offer none at all. A
/// key file known not to be here ([`key_checkable`], a profile synced from another device) gets
/// no `-i` either: ssh would skip it with a warning on every connection (#550). Nor does one with
/// a `%` token: ssh looks for an `-i` file before it expands tokens, so it only ever warns.
pub fn build_args(p: &Value, key_exists: &dyn Fn(&str) -> bool, defaults: &[&str]) -> Vec<String> {
    let mut args = ssh_options::args(p.get("extraOptions"));
    args.extend(defaults.iter().map(|d| d.to_string()));
    if let Some(port) = port_arg(p) {
        args.extend(["-p".to_string(), port]);
    }
    if let Some(key) = set(p, "identityFile") {
        let here = key_exists(key);
        let gone = !here && (key.contains('%') || key_checkable(key));
        if !gone {
            args.extend(["-i".to_string(), key.to_string()]);
        }
        if here {
            args.extend(["-o".to_string(), "IdentitiesOnly=yes".to_string()]);
        }
    }
    let host = field(p, "host").unwrap_or_default();
    args.push(set(p, "user").map_or(host.to_string(), |u| format!("{u}@{host}")));
    args
}

/// What an ssh that runs one command without a terminal gets first (ssh keeps the first value it
/// sees, so a profile's own options cannot undo them): no terminal, no forwards, X11 or agent, no
/// local command and no configured remote one, no connection master, neither its own nor one
/// already running (a `ControlPath` from the user's config).
pub const COMMAND_OPTIONS: [&str; 17] = [
    "-T",
    "-o",
    "ClearAllForwardings=yes",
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

/// What such an ssh does about a host key this device does not know. A changed one is refused
/// either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownKey {
    Refuse,
    /// ssh asks, through whoever answers its questions.
    Ask,
}

/// The ssh argv (without the program) that runs `command` on profile `p` without a terminal, or
/// why the profile cannot be used. `defaults` give way to the profile's own options. `--` ends
/// ssh's options before the destination: ssh reads options after the destination too.
pub fn command_args(
    p: &Value,
    command: &str,
    unknown: UnknownKey,
    defaults: &[&str],
    key_exists: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    if let Some(problem) = field_error(p) {
        return Err(problem);
    }
    if field(p, "host").is_none_or(|h| h.trim().is_empty()) {
        return Err("This server has no host. Edit it in Settings".into());
    }
    let mut args: Vec<String> = COMMAND_OPTIONS.iter().map(|a| a.to_string()).collect();
    let keys = match unknown {
        UnknownKey::Refuse => "StrictHostKeyChecking=yes",
        UnknownKey::Ask => "StrictHostKeyChecking=ask",
    };
    args.extend(["-o".to_owned(), keys.to_owned()]);
    args.extend(build_args(p, key_exists, defaults));
    let destination = args.pop().unwrap_or_default();
    args.extend(["--".to_owned(), destination, command.to_owned()]);
    Ok(args)
}

/// The argv for a server's one lasting connection, which runs `command` there
/// ([`crate::server_place::sh_command`]'s text): the keep-alive probes notice a dead line, and an
/// unknown host key is asked about.
pub fn server_args(
    p: &Value,
    command: &str,
    key_exists: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let mut defaults = KEEPALIVE_ARGS.to_vec();
    defaults.extend(CONNECT_TIMEOUT);
    // First, so that it holds whatever the profile's own options say: at this level ssh tells when
    // the login went through ([`crate::port_forward::connected`]).
    let mut args = vec!["-o".to_owned(), "LogLevel=VERBOSE".to_owned()];
    args.extend(command_args(p, command, UnknownKey::Ask, &defaults, key_exists)?);
    Ok(args)
}

/// The `-p` value, whatever the port is. A port ssh cannot read (a hand-edited `"22x"` or `22.5`)
/// makes ssh fail visibly, never quietly connect to 22, where a stored password would then be
/// offered.
pub(crate) fn port_arg(p: &Value) -> Option<String> {
    let port = p.get("port").filter(|v| js_truthy(v))?;
    Some(match port {
        Value::String(s) => s.clone(),
        // JavaScript prints a whole float as an integer (`2222.0` is `2222`); serde_json keeps `.0`.
        Value::Number(n) => match n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e21) {
            Some(whole) => format!("{whole}"),
            None => n.to_string(),
        },
        v => v.to_string(),
    })
}

/// A profile's `user@host:port`, parts left out when unset: [`Destination::text`] for a port the
/// profile may hold in any shape.
pub fn profile_destination(p: &Value) -> String {
    let host = field(p, "host").unwrap_or_default();
    let port = port_arg(p);
    let host = if port.is_some() && host.contains(':') { format!("[{host}]") } else { host.into() };
    let user = set(p, "user").map_or(String::new(), |u| format!("{u}@"));
    format!("{user}{host}{}", port.map_or(String::new(), |p| format!(":{p}")))
}

/// An ssh the app starts without a terminal (or a test's stand-in), one builder for all of them
/// (#866): `program` with `args` and `env` (`None`: removed), no console window on Windows, a
/// session of its own elsewhere (`own_session`). Its stdio is the caller's; one that must not
/// outlive the app is spawned through `trunkr_askpass::tether::spawn`.
pub fn hidden_command(
    program: &std::path::Path,
    args: &[String],
    env: &[(String, Option<String>)],
) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    for (key, value) in env {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    own_session(&mut cmd);
    cmd
}

/// An ssh the app starts without a terminal runs in a session of its own: with no controlling
/// terminal, a prompt nothing answers fails at once instead of waiting on the terminal the app was
/// started from.
#[cfg(unix)]
pub fn own_session(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe; it only drops the controlling terminal.
    unsafe {
        cmd.pre_exec(|| {
            (libc::setsid() != -1).then_some(()).ok_or_else(std::io::Error::last_os_error)
        });
    }
}

/// A tmux session id for a keep-alive pane: generated, never typed, and checked again here at the
/// sink before it goes into a remote command.
pub fn is_valid_session_id(id: &str) -> bool {
    (4..=16).contains(&id.len()) && id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
}

/// What the keep-alive wrapper prints when it re-attaches to a running session (#1185): the init
/// guard then types nothing, since whatever the commands were for already runs there.
pub const REATTACH_MARKER: &str = "[Trunkr] Re-attached";

/// The remote command of a keep-alive pane, as one argv element: `tmux new-session -A` creates or
/// attaches, after `has-session` said which (echoed as two words, so the command line itself never
/// holds the marker). A session that still runs under the app's former name is the pane's while
/// there is none under the new one. Without tmux the host gets a plain login shell and a warning.
/// tmux is looked for in [`PROGRAM_FOLDERS`] too. The command holds no single quote, so the outer
/// quoting cannot break. `None` for an invalid id: the pane connects plainly.
pub fn keep_alive_command(session_id: &str) -> Option<String> {
    if !is_valid_session_id(session_id) {
        return None;
    }
    Some(format!(
        concat!(
            "sh -c 'PATH=$PATH:{folders}; command -v tmux >/dev/null 2>&1 && ",
            "{{ s={new}{id}; tmux has-session -t $s 2>/dev/null || ",
            "{{ tmux has-session -t {former}{id} 2>/dev/null && s={former}{id}; }}; ",
            "tmux has-session -t $s 2>/dev/null && ",
            "echo \"[Trunkr]\" \"Re-attached to the running tmux session.\"; ",
            "exec tmux new-session -A -s $s; }}",
            " || {{ echo \"[Trunkr] tmux not found on this server: this terminal is not kept.\"; ",
            "exec \"${{SHELL:-sh}}\" -l; }}'"
        ),
        folders = PROGRAM_FOLDERS,
        new = TMUX_PREFIX,
        former = OLD_TMUX_PREFIX,
        id = session_id
    ))
}

/// What the wrapper of a pane in a server's folder prints when that folder is not there: the init
/// guard then types nothing, since the agent would start in the wrong place.
pub const NO_FOLDER_MARKER: &str = "[Trunkr] Folder not found";

/// What the wrapper prints when the server takes no settings file for `claude`: the init guard then
/// types the line that names none, or `claude` would not start.
pub const NO_SETTINGS_MARKER: &str = "[Trunkr] Could not write ~/.trunkr/claude-";

/// The folder of a server a pane starts in.
#[derive(Clone, Copy, Debug)]
pub struct InFolder<'a> {
    /// The path there, as the pane's leaf has it.
    pub folder: &'a str,
    /// What a `claude` there needs; `None` for a pane that starts none.
    pub claude: Option<ForClaude<'a>>,
}

/// What is put in place in the app's folder on a server before a `claude` starts there.
#[derive(Clone, Copy, Debug)]
pub struct ForClaude<'a> {
    /// The settings its start line names: the file's name and its text.
    pub settings: (&'a str, &'a str),
    /// The note of its project, which a hook of these settings hands to it.
    pub note: Option<&'a There>,
}

/// `text` in single quotes, for a POSIX shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Where else a program is on a server: a shell that is no login shell seldom has the folders of
/// `brew` in its `PATH`. One list for all that looks for tmux there, or a pane runs in one that the
/// connection which ends it does not find.
pub const PROGRAM_FOLDERS: &str = "$HOME/.local/bin:/usr/local/bin:/opt/homebrew/bin:\
    /home/linuxbrew/.linuxbrew/bin:/usr/bin:/bin";

/// The remote command of a pane in a server's folder, as one argv element. It runs in tmux, also
/// where the profile does not ask for that. A session that runs already is attached, after a line
/// that says so and its agent's last state. Without tmux the pane is a plain login shell in the
/// folder. A folder that is not there leaves a shell in the home folder and types nothing.
///
/// The folder is data only: it never stands in an option tmux expands formats in (`-c`), and
/// neither the agent's state nor the project note is part of what is typed. `None` for an invalid
/// id or folder.
pub fn project_command(session_id: &str, place: &InFolder) -> Option<String> {
    if !is_valid_session_id(session_id) || !folder_ok(place.folder) {
        return None;
    }
    let (file, settings) = place.claude.map(|claude| claude.settings).unwrap_or_default();
    let note = place.claude.and_then(|claude| claude.note);
    let text = note.and_then(|note| note.text.as_deref());
    let vars = format!(
        "d={} n={TMUX_PREFIX}{session_id} o={OLD_TMUX_PREFIX}{session_id} h=$HOME/{HOST_DIR} \
         f={file} s={TMUX_STATE} c={}\nk={} w={} m={}\nPATH=$PATH:{PROGRAM_FOLDERS}\n",
        quoted(place.folder),
        quoted(settings),
        note.map(|note| note.key.as_str()).unwrap_or_default(),
        if text.is_some() { "1" } else { "" },
        quoted(text.unwrap_or_default()),
    );
    let script = PROJECT_SCRIPT
        .replace("@NOTE_FILE@", NOTE_PREFIX)
        .replace("@NOTE_VAR@", NOTE_VAR)
        .replace("@TMUX_NOTE@", TMUX_NOTE);
    Some(sh_command(&(vars + &script)))
}

/// The shell script of [`project_command`], the same for every pane: `d` the folder, `n` the tmux
/// session and `o` its name under the app's former name, `h` the app's folder there, `f` the file
/// in it that gets the settings `c`, `s` the option with the agent's last state, `k` the key of the
/// project note and `m` its text, `w` set where that is known. A file is written beside its place
/// and moved there, never through a link. In a folder that is not there no agent runs, which the
/// pane is told as by an agent that ended.
const PROJECT_SCRIPT: &str = r#"
say() { printf '[Trunkr] %s\n' "$1"; }
state() { printf '\033]777;trunkr;%s\007' "$1"; }
put() {
  [ -L "$h" ] || [ -d "$h/$1" ] && return 1
  [ ! -L "$h/$1" ] && [ "$(cat "$h/$1" 2>/dev/null)" = "$2" ] && return 0
  t=$h/.$1.$$
  rm -f "$t" 2>/dev/null
  (umask 077; mkdir -p "$h" && set -C && printf '%s\n' "$2" >"$t") 2>/dev/null &&
    mv -f "$t" "$h/$1" 2>/dev/null && return 0
  rm -f "$t" 2>/dev/null
  return 1
}
put_status() { [ -z "$c" ] || put "$f" "$c" || say "Could not write ~/.trunkr/$f"; }
put_note() {
  [ -n "$k" ] && [ -n "$w" ] || return 0
  if [ -n "$m" ]; then
    put "@NOTE_FILE@$k.md" "$m" || say "Could not write the project note to ~/.trunkr"
  elif [ ! -L "$h" ]; then rm -f "$h/@NOTE_FILE@$k.md" 2>/dev/null; fi
}
go() {
  cd "$d" 2>/dev/null && return
  say "Folder not found: $d"
  state '{"k":"idle","label":"Idle"}'
  cd
  return 1
}
if ! command -v tmux >/dev/null 2>&1; then
  say "tmux not found on this server: this terminal is not kept."
  put_status
  put_note
  go
  export @NOTE_VAR@="$k"
  exec "${SHELL:-sh}" -l
fi
put_note
runs() { tmux has-session -t "$1" 2>/dev/null; }
runs "$n" || { runs "$o" && n=$o; }
if runs "$n"; then
  say "Re-attached to the running tmux session."
  l=$(tmux show-options -qv -t "$n:" "$s" 2>/dev/null)
  [ -n "$l" ] && state "$l"
  [ -n "$k" ] && tmux set-option -q -t "$n:" @TMUX_NOTE@ "$k" >/dev/null 2>&1
  exec tmux -u attach-session -t "$n"
fi
put_status
set -- -u new-session -s "$n"
go || set -- "$@" sh -c 'printf "[Trunkr] Folder not found: %s\n" "${1%/}"; exec "${SHELL:-sh}" -l' sh "$d/"
exec tmux "$@" \; set-option status off \; set-option set-titles on \; \
  set-option set-titles-string '#T' \; set-option -q allow-passthrough on \; \
  set-option -q @TMUX_NOTE@ "$k"
"#;

/// Hosts of many an SSH config that only have git: no servers to work on.
const NO_SERVERS: [&str; 5] =
    ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org", "ssh.dev.azure.com"];

/// The host aliases of an ssh_config: every `Host` line's names (separated by whitespace or `=`,
/// double-quoted ones whole, up to a word starting with `#`, as OpenSSH reads a trailing comment),
/// without patterns (`*`, `?`, `!`) and [`NO_SERVERS`], in order, once each. A `Host` line always
/// starts a new block, so no block tracking is needed.
pub fn parse_config_hosts(content: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in content.lines().map(|l| l.trim_matches(js_space)) {
        // A line with a lone CR or a Unicode line end in it is skipped.
        if line.starts_with('#') || line.contains(['\r', '\u{2028}', '\u{2029}']) {
            continue;
        }
        let Some(end) = line.find(|c: char| js_space(c) || c == '=') else { continue };
        let (keyword, rest) = line.split_at(end);
        if end == 0 || !keyword.eq_ignore_ascii_case("host") {
            continue;
        }
        let spaced = rest.trim_start_matches(js_space);
        let mut list = spaced.strip_prefix('=').map_or(spaced, |r| r.trim_start_matches(js_space));
        while !list.is_empty() && !list.starts_with('#') {
            let (alias, rest) = next_alias(list);
            list = rest.trim_start_matches(js_space);
            let pattern = alias.contains(['*', '?', '!']);
            let left_out = pattern || NO_SERVERS.contains(&alias);
            if !alias.is_empty() && !left_out && !out.iter().any(|a| a == alias) {
                out.push(alias.to_string());
            }
        }
    }
    out
}

/// The next alias of a `Host` line and what follows it: a double-quoted one whole, else up to the
/// next whitespace.
fn next_alias(list: &str) -> (&str, &str) {
    if let Some(q) = list.strip_prefix('"')
        && let Some(end) = q.find('"')
    {
        return (&q[..end], &q[end + 1..]);
    }
    list.split_at(list.find(js_space).unwrap_or(list.len()))
}

/// "web" → "web (copy)" → "web (copy 2)" … against the names taken, ignoring case, so the result
/// passes the unique-name check. Shared by profiles and groups.
fn copy_name(base: &str, existing: &[&str]) -> String {
    let fold = |n: &str| n.trim_matches(js_space).to_lowercase();
    let taken: Vec<String> = existing.iter().map(|n| fold(n)).collect();
    let stem = base.trim_matches(js_space);
    let name = |n: u32| match n {
        1 => format!("{stem} (copy)"),
        _ => format!("{stem} (copy {n})"),
    };
    (1..).map(name).find(|c| !taken.contains(&c.to_lowercase())).expect("a free number")
}

/// On a profile without a stored password: the user removed it by hand. Without this a device that
/// merely lost its `passwordEnc` looks the same in Settings Sync, which must heal that one and let
/// this one go (`trunkr_sync::payload::apply`). It names what it removed by the [`SECRET_ID`]
/// beside it, so it takes that copy and no newer one, whatever order the devices sync in.
pub const SECRET_REMOVED: &str = "secretRemoved";

/// Which password a profile holds: a password saved over an existing profile gets its own, and it
/// stays with that password on every device. One saved with a new profile or from before this field
/// has none, and an older build drops it when it edits the profile.
pub const SECRET_ID: &str = "secretId";

/// What the profile form saves: the whole truth for these fields, an empty one dropped.
#[derive(Default)]
pub struct ProfilePatch<'a> {
    pub name: &'a str,
    pub host: &'a str,
    pub user: Option<&'a str>,
    pub port: Option<u16>,
    pub identity_file: Option<&'a str>,
    pub keep_alive: bool,
    pub init_command: Option<&'a str>,
    /// `None` keeps the stored password, `Some(None)` removes it, `Some(Some(enc))` replaces it.
    pub password_enc: Option<Option<&'a str>>,
    /// The new password's [`SECRET_ID`], where `password_enc` replaces it.
    pub secret_id: &'a str,
    pub extra_options: &'a [String],
}

/// The profiles with `id` replaced by `patch`: a fresh object, the keys in their order. The list as
/// it was for an unknown id or a patch that breaks the field rule.
pub fn update_profile(profiles: &[Value], id: &str, patch: &ProfilePatch) -> Vec<Value> {
    let Some(idx) = profiles.iter().position(|p| field(p, "id") == Some(id)) else {
        return profiles.to_vec();
    };
    let check = json!({"host": patch.host, "user": patch.user, "identityFile": patch.identity_file,
        "extraOptions": patch.extra_options});
    if unsafe_fields(&check) {
        return profiles.to_vec();
    }
    let current = &profiles[idx];
    let mut next = Map::new();
    next.insert("id".into(), current["id"].clone());
    next.insert("name".into(), patch.name.trim_matches(js_space).into());
    next.insert("host".into(), patch.host.into());
    if let Some(user) = patch.user.filter(|u| !u.is_empty()) {
        next.insert("user".into(), user.into());
    }
    if let Some(port) = patch.port.filter(|&p| p != 0) {
        next.insert("port".into(), port.into());
    }
    if let Some(key) = patch.identity_file.filter(|k| !k.is_empty()) {
        next.insert("identityFile".into(), key.into());
    }
    if patch.keep_alive {
        next.insert("keepAlive".into(), true.into());
    }
    let init = patch.init_command.map(|c| c.trim_matches(js_space)).filter(|c| !c.is_empty());
    if let Some(init) = init {
        next.insert("initCommand".into(), init.into());
    }
    if !patch.extra_options.is_empty() {
        next.insert("extraOptions".into(), patch.extra_options.into());
    }
    let (password, removed) = match patch.password_enc {
        None => (current.get("passwordEnc").cloned(), current[SECRET_REMOVED] == true),
        Some(enc) => (enc.map(Value::from), enc.is_none()),
    };
    let secret_id = match patch.password_enc {
        Some(Some(_)) => Some(patch.secret_id.into()),
        _ => current.get(SECRET_ID).cloned(),
    };
    if let Some(id) = secret_id {
        next.insert(SECRET_ID.into(), id);
    }
    if let Some(password) = password {
        next.insert("passwordEnc".into(), password);
    } else if removed {
        next.insert(SECRET_REMOVED.into(), true.into());
    }
    let mut out = profiles.to_vec();
    out[idx] = Value::Object(next);
    out
}

/// A copy of profile `id` under `new_id` and a free "… (copy)" name, every field kept, the stored
/// password too. `None` for an unknown id.
pub fn duplicate_profile(profiles: &[Value], id: &str, new_id: &str) -> Option<Value> {
    let source = profiles.iter().find(|p| field(p, "id") == Some(id))?;
    let names: Vec<&str> = profiles.iter().filter_map(|p| field(p, "name")).collect();
    let mut copy = source.clone();
    copy["id"] = new_id.into();
    copy["name"] = copy_name(field(source, "name").unwrap_or_default(), &names).into();
    Some(copy)
}

/// One pick in a pane's SSH menu. `init_command`: the profile's "On connect, run", trimmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub reference: SshRef,
    pub name: String,
    pub init_command: Option<String>,
}

/// What every SSH menu offers: own profiles first, then the config aliases. A profile without a
/// text id (a hand-edited one) is left out: a pick could not name it.
pub fn target_list(profiles: &[Value], config_hosts: &[String]) -> Vec<Target> {
    let profile = |p: &Value| {
        Some(Target {
            reference: SshRef::Profile { id: field(p, "id")?.into() },
            name: field(p, "name").unwrap_or_default().into(),
            init_command: init_command(p),
        })
    };
    let alias = |h: &String| Target {
        reference: SshRef::ConfigHost { host: h.clone() },
        name: h.clone(),
        init_command: None,
    };
    profiles.iter().filter_map(profile).chain(config_hosts.iter().map(alias)).collect()
}

fn init_command(p: &Value) -> Option<String> {
    let command = field(p, "initCommand")?.trim_matches(js_space);
    (!command.is_empty()).then(|| command.to_string())
}

/// The name a pane on `reference` shows (`sshLabelFor`): its target's in `targets`, else the
/// alias or the typed destination; a profile that is gone is just `ssh`.
pub fn label(reference: &SshRef, targets: &[Target]) -> String {
    if let Some(t) = targets.iter().find(|t| t.reference == *reference) {
        return t.name.clone();
    }
    match reference {
        SshRef::ConfigHost { host } => host.clone(),
        SshRef::Adhoc(d) => d.text(),
        SshRef::Profile { .. } => "ssh".into(),
    }
}

/// Whether key path `file` names a network share (`\\host\share\id`, also after `~/`), by Windows'
/// rules on every device, since profiles sync: a look at it, ssh's or the app's, makes Windows
/// contact that host (and offer it the user's NTLM hash), a host a synced profile chose.
fn network_key(file: &str) -> bool {
    let rest = file.strip_prefix("~/").or_else(|| file.strip_prefix("~\\"));
    crate::path_links::is_network_path(rest.unwrap_or(file))
}

/// Whether this device can tell if key path `file` is here ([`identity_file_on_disk`]): an absolute
/// or `~/` path by this device's rules, or a Windows drive path (`C:\…`), never here off Windows.
/// On Windows also a rooted one without a drive (`/Users/…`, made on a Mac). Not a `%` token or a
/// relative path (ssh resolves them), nor a network path (never looked at).
pub fn key_checkable(file: &str) -> bool {
    if file.contains('%') || network_key(file) {
        return false;
    }
    let b = file.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b"\\/".contains(&b[2]);
    let home = file == "~" || file.starts_with("~/") || file.starts_with("~\\");
    let rooted = cfg!(windows) && file.starts_with(['/', '\\']);
    drive || home || rooted || std::path::Path::new(file).is_absolute()
}

/// Whether a profile's key file is on this device (`identityFileOnDisk`): the file or its `.pub`
/// (how an agent-held key is often named). A path with a `%` token or a relative one answers no,
/// the side ssh behaved on before `IdentitiesOnly` was passed (#851). A network path answers no
/// unlooked ([`network_key`]).
pub fn identity_file_on_disk(
    file: &str,
    home: &std::path::Path,
    exists: impl Fn(&std::path::Path) -> bool,
) -> bool {
    let Some(path) = key_path(file, home) else { return false };
    let mut public = path.clone().into_os_string();
    public.push(".pub");
    exists(&path) || exists(std::path::Path::new(&public))
}

/// What a profile's key file is not (#740): a folder.
pub const KEY_FOLDER: &str = "Key file is a folder, not a key";

/// Why profile `p`'s key file cannot be handed to ssh on this device: it is a folder here (`is_dir`
/// looks), which ssh would take for a key and fail on. Every spawn of a profile asks, so a profile
/// saved by other means than the checks of Settings and `add_ssh_profile` starts nothing and says
/// why.
pub fn key_folder_problem(
    p: &Value,
    home: &std::path::Path,
    is_dir: impl Fn(&std::path::Path) -> bool,
) -> Option<&'static str> {
    let path = key_path(set(p, "identityFile")?, home)?;
    is_dir(&path).then_some(KEY_FOLDER)
}

/// Where key path `file` is on this device, when it can tell ([`key_checkable`]).
fn key_path(file: &str, home: &std::path::Path) -> Option<std::path::PathBuf> {
    if !key_checkable(file) {
        return None;
    }
    let path = if file == "~" {
        home.to_path_buf()
    } else if let Some(rest) = file.strip_prefix("~/").or_else(|| file.strip_prefix("~\\")) {
        home.join(rest)
    } else if file.starts_with(['/', '\\']) {
        // As given off Windows; on Windows ssh reads it on its current drive, taken as the home's.
        home.join(file)
    } else {
        std::path::PathBuf::from(file)
    };
    path.is_absolute().then_some(path)
}

/// A key file given as its public half (`id_ed25519.pub`, picked beside the key, #573): ssh needs
/// the private one, so that one when it is here. Anything else as it is.
pub fn private_key<'a>(
    file: &'a str,
    home: &std::path::Path,
    exists: impl Fn(&std::path::Path) -> bool,
) -> &'a str {
    match file.strip_suffix(".pub") {
        Some(private) if key_path(private, home).is_some_and(|p| exists(&p)) => private,
        _ => file,
    }
}

/// One row of a pane's target menu: the leaf's `ssh` it sets (`None` = local), its name, and
/// whether it is the pane's own.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuChoice {
    pub target: Option<Value>,
    pub name: String,
    pub current: bool,
}

/// This device as a place a pane runs on, beside the SSH targets.
pub const THIS_PC: &str = crate::here!(Begin);

/// A pane's target menu: this device, the pane's own ad-hoc destination (in no list, so
/// listed as itself), then every target. `current`: the leaf's `ssh`.
pub fn menu_choices(current: Option<&Value>, targets: &[Target]) -> Vec<MenuChoice> {
    let own = current.and_then(SshRef::from_json);
    let mut choices =
        vec![MenuChoice { target: None, name: THIS_PC.into(), current: current.is_none() }];
    // Also one this app cannot read (a port 0 from a hand-edited layout): the pane is on it.
    let adhoc = current.filter(|c| c.get("kind").and_then(Value::as_str) == Some("adhoc"));
    if let Some(raw) = adhoc {
        let name = match &own {
            Some(SshRef::Adhoc(d)) => d.text(),
            _ => raw_destination(raw),
        };
        choices.push(MenuChoice { target: Some(raw.clone()), name, current: true });
    }
    choices.extend(targets.iter().map(|t| MenuChoice {
        target: Some(crate::wizard::ssh_ref_json(&t.reference)),
        name: t.name.clone(),
        current: own.as_ref() == Some(&t.reference),
    }));
    choices
}

/// A pane's target menu lists every target up to this many (#606).
pub const MENU_ALL_MAX: usize = 8;
/// Past [`MENU_ALL_MAX`], how many recently used targets it lists besides the pane's own.
pub const MENU_RECENT_MAX: usize = 5;

/// The targets a pane's menu lists, and whether "All SSH targets…" follows them: all of them up
/// to [`MENU_ALL_MAX`]; past that, so the menu fits on the screen (#606), the pane's own
/// (`current`, a leaf's `ssh`) and the most recently used (`mru`: the Ctrl+K picker's recent-use
/// keys, most recent first).
pub fn menu_targets(
    current: Option<&Value>,
    targets: &[Target],
    mru: &[String],
) -> (Vec<Target>, bool) {
    if targets.len() <= MENU_ALL_MAX {
        return (targets.to_vec(), false);
    }
    let own = current.and_then(SshRef::from_json);
    let mut out: Vec<Target> =
        targets.iter().filter(|t| Some(&t.reference) == own.as_ref()).take(1).cloned().collect();
    let cap = out.len() + MENU_RECENT_MAX;
    let recent = mru.iter().filter_map(|k| targets.iter().find(|t| ssh_key(&t.reference) == *k));
    for t in recent {
        if out.len() == cap {
            break;
        }
        if !out.iter().any(|o| o.reference == t.reference) {
            out.push(t.clone());
        }
    }
    (out, true)
}

/// Whether `target` is where the pane already runs (`current`, a leaf's `ssh`): a pick of it
/// switches nothing.
pub fn is_own_target(current: Option<&Value>, target: &Value) -> bool {
    let Some(current) = current else { return false };
    current == target
        || SshRef::from_json(current).is_some_and(|c| SshRef::from_json(target) == Some(c))
}

/// `user@host:port` of an ad-hoc target that does not read, from what it holds.
fn raw_destination(v: &Value) -> String {
    let user = v.get("user").and_then(Value::as_str).filter(|u| !u.is_empty());
    let host = v.get("host").and_then(Value::as_str).unwrap_or("?");
    let port = v.get("port").map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}{host}{port}", user.map(|u| format!("{u}@")).unwrap_or_default())
}

/// The question before a pane switches target (`sshSwitchConfirm`): title, body and the
/// confirming button. `target`: the new target's name, `None` back to local; `own_command`: the
/// pane's own run-on-open lines, which an SSH pane types on the host; `ends`: what stops with it, if
/// anything.
pub fn switch_confirm(
    target: Option<&str>,
    own_command: Option<&str>,
    ends: &str,
) -> (String, String, String) {
    let ends = if ends.is_empty() { String::new() } else { format!(" {ends}") };
    let Some(target) = target else {
        return (
            "Back to local terminal".into(),
            format!("This restarts the terminal on {}.{ends}", crate::here!()),
            "Restart terminal".into(),
        );
    };
    let typed = if own_command.is_some_and(|c| !c.trim().is_empty()) {
        " Its \u{26a1} Run on open command will be typed on the server after login."
    } else {
        ""
    };
    (
        "Connect via SSH".into(),
        format!("This restarts the terminal on \u{201c}{target}\u{201d}.{ends}{typed}"),
        "Connect".into(),
    )
}

/// How a pane's ssh starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spawn {
    pub args: Vec<String>,
    /// The pane's title.
    pub label: String,
    /// The stored password (encrypted), to answer ssh's prompt once.
    pub password_enc: Option<String>,
    /// The `-i` key: the one key a stored password may answer the passphrase of (#1140).
    pub identity_file: Option<String>,
    pub init_command: Option<String>,
    /// The profile names a jump host, whose ssh prompts on the same terminal: the screen-reading
    /// autofill must then stay away, or it would answer the hop's prompt with this password.
    pub proxy_jump: bool,
}

/// A pane's ssh: argv and title, or `None` when the profile is gone or breaks the field rule (the
/// pane then says why, [`spawn_refusal`]). A keep-alive profile with a valid session id runs inside
/// tmux, with a connect timeout and `-t`; without an id it connects plainly. An ad-hoc destination
/// is checked again here and gets no key, password, keep-alive or init command.
///
/// A pane in a folder of the server (`place`) always runs in tmux ([`project_command`]), and only
/// on a saved profile. The profile's "On connect" command is not for it: that could leave the
/// folder.
pub fn resolve_spawn(
    reference: &SshRef,
    profiles: &[Value],
    session_id: Option<&str>,
    place: Option<&InFolder>,
    key_exists: &dyn Fn(&str) -> bool,
) -> Option<Spawn> {
    let plain = |args: Vec<String>, label: String| Spawn {
        args,
        label,
        password_enc: None,
        identity_file: None,
        init_command: None,
        proxy_jump: false,
    };
    match reference {
        SshRef::ConfigHost { .. } | SshRef::Adhoc(_) if place.is_some() => None,
        SshRef::ConfigHost { host } => {
            if host.starts_with('-') || shell_host(host) {
                return None;
            }
            let mut args: Vec<String> = KEEPALIVE_ARGS.iter().map(|a| a.to_string()).collect();
            args.push(host.clone());
            Some(plain(args, host.clone()))
        }
        SshRef::Adhoc(d) => {
            if !adhoc_allowed(d) {
                return None;
            }
            let p = json!({"host": d.host, "user": d.user, "port": d.port});
            Some(plain(build_args(&p, &|_| false, &KEEPALIVE_ARGS), d.text()))
        }
        SshRef::Profile { id } => {
            let p = profiles.iter().find(|p| field(p, "id") == Some(id.as_str()))?;
            if unsafe_fields(p) {
                return None;
            }
            let mut defaults: Vec<&str> = KEEPALIVE_ARGS.to_vec();
            let tmux = match place {
                Some(place) => {
                    // A command of the user's ssh_config for this host would refuse this one.
                    defaults.extend(["-o", "RemoteCommand=none"]);
                    Some(project_command(session_id?, place)?)
                }
                None => {
                    session_id.filter(|_| js_truthy(&p["keepAlive"])).and_then(keep_alive_command)
                }
            };
            if tmux.is_some() {
                defaults.extend(CONNECT_TIMEOUT);
                defaults.push("-t");
            }
            let mut args = build_args(p, key_exists, &defaults);
            args.extend(tmux);
            Some(Spawn {
                args,
                label: field(p, "name").unwrap_or_default().into(),
                password_enc: set(p, "passwordEnc").map(str::to_string),
                identity_file: set(p, "identityFile").map(str::to_string),
                init_command: init_command(p).filter(|_| place.is_none()),
                proxy_jump: ssh_options::has_proxy_jump(p.get("extraOptions")),
            })
        }
    }
}

/// Why a pane in `folder` of `reference`'s server never starts ([`resolve_spawn`] says no too).
pub fn folder_refusal(reference: &SshRef, folder: &str) -> Option<&'static str> {
    if !matches!(reference, SshRef::Profile { .. }) {
        return Some("Only a server saved in Settings opens in a folder");
    }
    (!folder_ok(folder)).then_some("This pane's folder on the server is not a valid path")
}

/// Why [`resolve_spawn`] said no, in the words the pane shows: a profile that still exists but
/// breaks the rule must not read as "no longer in Settings" (#1042), and a refused option is named.
pub fn spawn_refusal(reference: &SshRef, profiles: &[Value]) -> String {
    let profile = match reference {
        SshRef::Adhoc(_) => return ADHOC_REFUSAL.into(),
        SshRef::Profile { id } => profiles.iter().find(|p| field(p, "id") == Some(id.as_str())),
        SshRef::ConfigHost { .. } => None,
    };
    let Some(p) = profile else {
        return NO_PROFILE.into();
    };
    if let Some(problem) = ssh_options::list_problem(p.get("extraOptions")) {
        return format!("This server has an option Trunkr does not run ({problem}). {EDIT}");
    }
    if field(p, "identityFile").is_some_and(network_key) {
        return format!("This server's key is on a network share. {EDIT}");
    }
    BAD_FIELDS.into()
}

const EDIT: &str = "Edit it in Settings";
const NO_PROFILE: &str =
    "This server is no longer in Settings. Pick another connection for this pane";
const BAD_FIELDS: &str = concat!(
    "This server's host, user or key path contains characters ssh would misread. ",
    "Edit it in Settings"
);
const ADHOC_REFUSAL: &str = concat!(
    "This SSH address is not valid: host and user must not start with \"-\", ",
    "contain control characters, or be longer than 255 characters, the host takes no ",
    "spaces and the user no quotes, and the port must be 1-65535"
);

/// The profiles a group opens, in pane order, and how many of its members name no profile here: a
/// normal state (a deleted profile, or one a sync has not brought yet), never an error. Two
/// profiles with one id (hand-edited) resolve to the first, as [`resolve_spawn`] picks it.
pub fn resolve_group<'a>(group: &Value, profiles: &'a [Value]) -> (Vec<&'a Value>, usize) {
    let ids = group.get("memberIds").and_then(Value::as_array);
    let mut members = Vec::new();
    let mut missing = 0;
    for id in ids.into_iter().flatten() {
        match profiles.iter().find(|p| p.get("id") == Some(id)) {
            Some(p) => members.push(p),
            None => missing += 1,
        }
    }
    (members, missing)
}

/// The groups without a deleted profile; a group that did not name it stays as it was.
pub fn prune_group_members(groups: &[Value], profile_id: &str) -> Vec<Value> {
    let id = Value::from(profile_id);
    let named = |g: &Value| g["memberIds"].as_array().is_some_and(|m| m.contains(&id));
    let prune = |g: &Value| {
        let mut g = g.clone();
        if let Some(members) = g["memberIds"].as_array_mut() {
            members.retain(|i| i != profile_id);
        }
        g
    };
    groups.iter().map(|g| if named(g) { prune(g) } else { g.clone() }).collect()
}

/// The groups with `id` given a new name and members (both the whole truth); as they were for an
/// unknown id.
pub fn update_group(groups: &[Value], id: &str, name: &str, member_ids: &[String]) -> Vec<Value> {
    let mut out = groups.to_vec();
    if let Some(at) = groups.iter().position(|g| field(g, "id") == Some(id)) {
        out[at] = json!({"id": id, "name": name.trim_matches(js_space), "memberIds": member_ids});
    }
    out
}

/// A copy of group `id` under `new_id` and a free "… (copy)" name, same members in the same order.
pub fn duplicate_group(groups: &[Value], id: &str, new_id: &str) -> Option<Value> {
    let source = groups.iter().find(|g| field(g, "id") == Some(id))?;
    let names: Vec<&str> = groups.iter().filter_map(|g| field(g, "name")).collect();
    let name = copy_name(field(source, "name").unwrap_or_default(), &names);
    Some(json!({"id": new_id, "name": name, "memberIds": source["memberIds"].clone()}))
}

#[cfg(test)]
mod tests {
    use super::{Destination, SshRef, adhoc_allowed, parse_destination, user_problem};

    fn dest(host: &str, user: Option<&str>, port: Option<u16>) -> Destination {
        Destination { host: host.into(), user: user.map(Into::into), port }
    }

    fn parses(text: &str, host: &str, user: Option<&str>, port: Option<u16>) {
        assert_eq!(parse_destination(text), Some(dest(host, user, port)), "{text}");
    }

    #[test]
    fn parses_user_host_and_port() {
        parses("host", "host", None, None);
        parses("root@host", "host", Some("root"), None);
        parses("root@host:2222", "host", Some("root"), Some(2222));
        parses("10.0.0.9:2200", "10.0.0.9", None, Some(2200));
        // The last `@` separates, as in ssh; an empty user is none.
        parses("a@b@host", "host", Some("a@b"), None);
        parses("@host", "host", None, None);
        parses("host:0022", "host", None, Some(22));
        parses("host:65535", "host", None, Some(65535));
    }

    #[test]
    fn where_a_pane_connects_to_is_read_as_it_was_written() {
        let to = |user, port| SshRef::Adhoc(dest("box", user, port));
        let profile = SshRef::Profile { id: "p1".into() };
        let host = SshRef::ConfigHost { host: "build".into() };
        for at in [profile, host, to(None, None), to(Some("me"), Some(2222))] {
            assert_eq!(SshRef::from_json(&at.to_json()), Some(at));
        }
    }

    #[test]
    fn reads_ipv6_bare_and_bracketed() {
        parses("::1", "::1", None, None);
        parses("[::1]:2222", "::1", None, Some(2222));
        parses("u@[2001:db8::1]", "2001:db8::1", Some("u"), None);
    }

    #[test]
    fn refuses_what_is_no_destination() {
        let bad = [
            "",
            "@",
            "has space",
            "root@has space",
            "a\tb",
            "a\u{7f}b",
            "a\u{1}b",
            "a\u{a0}b",
            "a\u{feff}b",
            "-oProxyCommand=calc",
            "root@-oProxyCommand=calc",
            "-u@host",
            "host:0",
            "host:99999",
            "host:65536",
            "a\u{2005}b",
            "a\u{1680}b",
            "a\u{3000}b",
            "host:22x",
            "host:",
            "[::1",
            "[::1]x",
            "[::1]:",
            "[]:22",
        ];
        for d in bad {
            assert_eq!(parse_destination(d), None, "{d:?}");
        }
    }

    #[test]
    fn text_reads_back_as_the_same_destination() {
        let cases = [
            dest("host", None, None),
            dest("host", Some("root"), Some(2222)),
            dest("::1", None, Some(22)),
            dest("::1", Some("u"), None),
        ];
        for d in cases {
            assert_eq!(parse_destination(&d.text()), Some(d.clone()), "{}", d.text());
        }
        assert_eq!(dest("::1", None, Some(22)).text(), "[::1]:22");
        assert_eq!(dest("h", Some(""), None).text(), "h");
        // Port 0 counts as none, brackets included.
        assert_eq!(dest("h", None, Some(0)).text(), "h");
        assert_eq!(dest("::1", None, Some(0)).text(), "::1");
    }

    #[test]
    fn lengths_count_in_utf16_units() {
        let emoji = "\u{1F600}";
        assert!(!adhoc_allowed(&dest(&emoji.repeat(128), None, None)));
        assert!(adhoc_allowed(&dest(&format!("{}a", emoji.repeat(127)), None, None)));
    }

    /// Main's guard on a destination that never went through the parser (a restored layout).
    #[test]
    fn adhoc_checks_a_destination_that_skipped_the_parser() {
        for host in ["h\nx", "h\u{3000}x", "h\u{2005}x", "h\u{1680}x"] {
            assert!(!adhoc_allowed(&dest(host, None, None)), "{host:?}");
        }
        for user in ["a\u{1}b", "a\u{2028}b", "a -o"] {
            assert!(!adhoc_allowed(&dest("h", Some(user), None)), "{user:?}");
        }
    }

    #[test]
    fn adhoc_takes_what_main_would_connect_to() {
        assert!(adhoc_allowed(&dest(&"a".repeat(255), None, None)));
        assert!(!adhoc_allowed(&dest(&"a".repeat(256), None, None)));
        assert!(!adhoc_allowed(&dest("h", Some(&"u".repeat(256)), None)));
        assert!(!adhoc_allowed(&dest("h", Some("a\"b"), None)));
        assert!(!adhoc_allowed(&dest("-h", None, None)));
        assert!(!adhoc_allowed(&dest("h", Some("-u"), None)));
        assert!(!adhoc_allowed(&dest("h h", None, None)));
        assert!(!adhoc_allowed(&dest("h", Some(""), None)));
        assert!(!adhoc_allowed(&dest("h", None, Some(0))));
        assert!(adhoc_allowed(&dest("h", Some("John Doe"), Some(22))));
        assert!(!adhoc_allowed(&dest("h$(id)", None, None)));
        assert!(!adhoc_allowed(&dest("h", Some("u;id"), None)));
        assert!(adhoc_allowed(&dest("fe80::1%eth0", Some(r"CORP\jdoe"), None)));
    }

    #[test]
    fn user_rule_names_its_reason() {
        assert_eq!(user_problem("John Doe"), None);
        assert_eq!(user_problem("a\"b"), Some("User must not contain quotes"));
        assert_eq!(user_problem("a -o"), Some("User must not have \"-\" after a space"));
        assert_eq!(user_problem(" a"), Some("User: plain spaces between words only"));
        assert_eq!(user_problem("a "), Some("User: plain spaces between words only"));
        assert_eq!(user_problem("a\u{a0}b"), Some("User: plain spaces between words only"));
        let shell = Some("User must not contain shell characters");
        for user in ["a'b", "a`id`", "a;b", "a&b", "a|b", "a(b)", "a{b}", "a<b", "a>b", r"CORP\"] {
            assert_eq!(user_problem(user), shell, "{user:?}");
        }
        // OpenSSH's own user rule keeps these: a Windows domain account, a machine account.
        assert_eq!(user_problem(r"CORP\jdoe"), None);
        assert_eq!(user_problem("svc$"), None);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn base() -> Value {
        json!({"id": "p1", "name": "web", "host": "example.com"})
    }

    fn with(mut p: Value, key: &str, v: Value) -> Value {
        p[key] = v;
        p
    }

    fn no_key(_: &str) -> bool {
        false
    }

    fn present(_: &str) -> bool {
        true
    }

    fn profile(id: &str) -> SshRef {
        SshRef::Profile { id: id.into() }
    }

    /// The spawn of profile p1 when it is `p`, no session id, no key file here.
    fn spawn(p: Value) -> Option<Spawn> {
        resolve_spawn(&profile("p1"), &[p], None, None, &no_key)
    }

    fn args(p: &Value) -> Vec<String> {
        build_args(p, &no_key, &[])
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    /// As JSON text, key order included: serde_json's map equality ignores the order.
    fn text(v: &Value) -> String {
        serde_json::to_string(v).unwrap()
    }

    /// The objects as they are stored, the keys in their order.
    #[test]
    fn update_duplicate_and_group_keep_the_key_order() {
        let list = [json!({"x": 1, "passwordEnc": "e", "name": "web", "host": "h", "id": "p1"})];
        let options = ["Compression=yes".to_string()];
        let patch = ProfilePatch {
            name: "web",
            host: "h",
            user: Some("u"),
            port: Some(22),
            identity_file: Some("/k"),
            keep_alive: true,
            init_command: Some(" cd /srv "),
            password_enc: None,
            secret_id: "",
            extra_options: &options,
        };
        let want = json!({"id": "p1", "name": "web", "host": "h", "user": "u", "port": 22,
            "identityFile": "/k", "keepAlive": true, "initCommand": "cd /srv",
            "extraOptions": ["Compression=yes"], "passwordEnc": "e"});
        assert_eq!(text(&update_profile(&list, "p1", &patch)[0]), text(&want));
        // A duplicate is the source spread: every key stays where it was.
        let dup = duplicate_profile(&list, "p1", "n").unwrap();
        let want =
            json!({"x": 1, "passwordEnc": "e", "name": "web (copy)", "host": "h", "id": "n"});
        assert_eq!(text(&dup), text(&want));
        let groups = [json!({"name": "G", "id": "g", "memberIds": []})];
        let updated = update_group(&groups, "g", "H", &[]);
        assert_eq!(text(&updated[0]), text(&json!({"id": "g", "name": "H", "memberIds": []})));
    }

    /// The update path checks every field the spawn checks.
    #[test]
    fn update_refuses_every_field_the_rule_refuses() {
        let list = [base()];
        let ok = ProfilePatch { name: "web", host: "other.example.com", ..ProfilePatch::default() };
        let refused = [
            ProfilePatch { user: Some("-l"), ..ok },
            ProfilePatch { user: Some("a\nb"), ..ok },
            ProfilePatch { identity_file: Some("-i"), ..ok },
            ProfilePatch { identity_file: Some("C:/k \"x\""), ..ok },
        ];
        for patch in &refused {
            assert_eq!(update_profile(&list, "p1", patch), list);
        }
        assert_eq!(update_profile(&list, "p1", &ok)[0]["host"], "other.example.com");
    }

    #[test]
    fn keep_alive_and_init_command_are_set_and_dropped() {
        let list = [base()];
        let patch = |keep_alive: bool, init: &'static str| ProfilePatch {
            name: "web",
            host: "h",
            keep_alive,
            init_command: Some(init),
            ..ProfilePatch::default()
        };
        let on = update_profile(&list, "p1", &patch(true, " cd /srv "));
        assert_eq!(on[0]["keepAlive"], true);
        assert_eq!(on[0]["initCommand"], "cd /srv");
        let off = update_profile(&on, "p1", &patch(false, "   "));
        assert!(off[0].get("keepAlive").is_none() && off[0].get("initCommand").is_none());
    }

    /// A port ssh cannot read fails visibly, never becomes 22.
    #[test]
    fn odd_ports_and_keep_alive_values_are_taken_as_they_are() {
        let port = |v: Value| args(&with(base(), "port", v));
        assert_eq!(port(json!("2222")), ["-p", "2222", "example.com"]);
        assert_eq!(port(json!("22x")), ["-p", "22x", "example.com"]);
        assert_eq!(port(json!(22.5)), ["-p", "22.5", "example.com"]);
        // `2222.0` in the JSON is the number 2222 to JavaScript.
        let whole: Value = serde_json::from_str("2222.0").unwrap();
        assert_eq!(port(whole), ["-p", "2222", "example.com"]);
        assert_eq!(port(json!(0)), ["example.com"]);
        assert_eq!(port(json!(null)), ["example.com"]);
        let ka = with(base(), "keepAlive", json!(1));
        let tmux = resolve_spawn(&profile("p1"), &[ka], Some("abc12345"), None, &no_key).unwrap();
        assert!(tmux.args.last().unwrap().starts_with("sh -c"));
    }

    #[test]
    fn a_config_alias_that_looks_like_an_option_is_refused() {
        let alias = SshRef::ConfigHost { host: "-v".into() };
        assert_eq!(resolve_spawn(&alias, &[], None, None, &no_key), None);
        let refusal = spawn_refusal(&alias, &[]);
        assert_eq!(
            refusal,
            "This server is no longer in Settings. Pick another connection for this pane"
        );
    }

    #[test]
    fn user_options_lead_even_in_a_keep_alive_pane() {
        let p = with(base(), "extraOptions", json!(["ConnectTimeout=5"]));
        let p = with(p, "keepAlive", json!(true));
        let args =
            resolve_spawn(&profile("p1"), &[p], Some("abcd1234"), None, &no_key).unwrap().args;
        assert_eq!(args[..2], ["-o", "ConnectTimeout=5"]);
        let at = |a: &str| args.iter().position(|x| x == a).unwrap();
        assert!(at("ConnectTimeout=5") < at("ConnectTimeout=15"));
        assert_eq!(args[args.len() - 2], "example.com");
        let none = with(base(), "extraOptions", json!(["ProxyJump=none"]));
        assert!(!spawn(with(none, "passwordEnc", json!("x"))).unwrap().proxy_jump);
    }

    #[test]
    fn host_lines_with_a_lone_cr_or_unicode_line_end_are_skipped() {
        assert!(parse_config_hosts("Host a\rHost b").is_empty());
        assert!(parse_config_hosts("Host a\u{2028}b").is_empty());
        assert_eq!(parse_config_hosts("Host a\r\nHost b"), ["a", "b"]);
    }

    #[test]
    fn update_group_replaces_only_the_first_with_that_id() {
        let a = json!({"id": "g", "name": "A", "memberIds": []});
        let b = json!({"id": "g", "name": "B", "memberIds": []});
        let out = update_group(&[a, b], "g", "C", &[]);
        assert_eq!((out[0]["name"].clone(), out[1]["name"].clone()), (json!("C"), json!("B")));
    }

    #[test]
    fn a_profile_without_a_text_id_is_no_target() {
        let profiles = [json!({"id": 5, "name": "x", "host": "h"}), base()];
        assert_eq!(target_list(&profiles, &[]).len(), 1);
    }

    #[test]
    fn builds_the_argv_destination_last() {
        assert_eq!(args(&base()), ["example.com"]);
        assert_eq!(args(&with(base(), "user", json!("root"))), ["root@example.com"]);
        let full = json!({"host": "example.com", "user": "deploy", "port": 2222,
            "identityFile": "/k"});
        let want = ["-p", "2222", "-i", "/k", "-o", "IdentitiesOnly=yes", "deploy@example.com"];
        assert_eq!(build_args(&full, &present, &[]), want);
        let empty = with(with(base(), "user", json!("")), "identityFile", json!(""));
        assert_eq!(args(&empty), ["example.com"]);
    }

    /// #851: IdentitiesOnly only with a key file, and only one that is on this device.
    #[test]
    fn identities_only_needs_a_key_file_that_is_here() {
        let keyed = with(base(), "identityFile", json!("/k/id"));
        let with_key = build_args(&keyed, &present, &[]);
        let at = with_key.iter().position(|a| a == "IdentitiesOnly=yes").unwrap();
        assert_eq!(with_key[at - 1], "-o");
        assert_eq!(with_key.last().unwrap(), "example.com");
        let no_file =
            [base(), with(base(), "identityFile", json!("")), with(base(), "port", json!(22))];
        for p in no_file {
            assert!(!build_args(&p, &present, &[]).join(" ").contains("IdentitiesOnly"));
        }
        let only = "IdentitiesOnly=yes".to_string();
        let profiles = std::slice::from_ref(&keyed);
        let here = resolve_spawn(&profile("p1"), profiles, None, None, &present).unwrap();
        assert!(here.args.contains(&only));
        assert!(!spawn(keyed).unwrap().args.contains(&only));
    }

    /// #550: a key file known not to be on this device (a profile synced from another one) gets
    /// no `-i`, or ssh warns on every connection; where this device cannot tell, `-i` stays.
    #[test]
    fn a_key_file_known_missing_here_is_left_out() {
        let argv = |key: &str, here: bool| {
            build_args(&with(base(), "identityFile", json!(key)), &|_| here, &[])
        };
        let absolute = if cfg!(windows) { r"C:\k\id" } else { "/k/id" };
        // A drive path is never here off Windows; on Windows it is an absolute one. A Mac's path
        // is one on Windows too. ssh looks for a `%` path before expanding it: it only warns.
        let keys = [absolute, "~/.ssh/id", r"C:\Users\me\.ssh\id", "C:/Users/me/.ssh/id"];
        for key in keys.into_iter().chain(["/Users/me/.ssh/id", "~/.ssh/%h", "%d/.ssh/id"]) {
            assert_eq!(argv(key, false), ["example.com"], "{key}");
            assert_eq!(argv(key, true), ["-i", key, "-o", "IdentitiesOnly=yes", "example.com"]);
        }
        for key in [".ssh/id", "id_ed25519"] {
            assert_eq!(argv(key, false), ["-i", key, "example.com"], "{key}");
        }
        // Through the real check, as a launch asks it: off Windows a drive path is never here.
        let home = std::path::Path::new(if cfg!(windows) { r"C:\Users\u" } else { "/home/u" });
        let look = |f: &str| identity_file_on_disk(f, home, |p: &std::path::Path| p.is_absolute());
        let keyed = with(base(), "identityFile", json!(r"D:\keys\id"));
        let drive = resolve_spawn(&profile("p1"), &[keyed], None, None, &look).unwrap().args;
        assert_eq!(drive.contains(&"-i".to_string()), cfg!(windows));
    }

    /// #569: this device's key file stands in for the synced one in the argv and the spawn; a
    /// profile without one of its own connects as before.
    #[test]
    fn this_devices_key_file_wins_over_the_synced_one() {
        let synced = with(base(), "identityFile", json!("/other-pc/id"));
        let mine = json!({DEVICE_KEYS: {"p1": "/this-pc/id", "p2": "/other/id"}});
        let here = |key: &str| key == "/this-pc/id";
        let p = with_device_key(&synced, Some(&mine));
        let want = ["-i", "/this-pc/id", "-o", "IdentitiesOnly=yes", "example.com"];
        assert_eq!(build_args(&p, &here, &[]), want);
        let spawn = resolve_spawn(&profile("p1"), &[p], None, None, &here).unwrap();
        assert_eq!(spawn.identity_file.as_deref(), Some("/this-pc/id"), "askpass answers it");
        // `""`: no key file on this device, whatever the synced profile names.
        let none_here = with_device_key(&synced, Some(&json!({DEVICE_KEYS: {"p1": ""}})));
        assert_eq!(build_args(&none_here, &present, &[]), ["example.com"]);
        // None of its own (none, another profile's or a hand-edited one): as before.
        let none = [
            json!({}),
            json!({DEVICE_KEYS: {"p2": "/other/id"}}),
            json!({DEVICE_KEYS: {"p1": 7}}),
            json!({DEVICE_KEYS: "/this-pc/id"}),
        ];
        assert_eq!(with_device_key(&synced, None), synced);
        for settings in &none {
            assert_eq!(with_device_key(&synced, Some(settings)), synced, "{settings}");
        }
        // A profile that names no key gets this device's all the same.
        assert_eq!(with_device_key(&base(), Some(&mine))["identityFile"], "/this-pc/id");
    }

    #[test]
    fn reads_the_host_aliases_of_an_ssh_config() {
        let config = "# comment\nHost web\n  HostName example.com\n\nHost db backup\nHost *\n\
                      Host *.internal\nHost !prod";
        assert_eq!(parse_config_hosts(config), ["web", "db", "backup"]);
        assert_eq!(parse_config_hosts("host a\nHOST a\nHost b"), ["a", "b"]);
        assert!(parse_config_hosts("").is_empty());
        assert_eq!(parse_config_hosts("  Host   web  "), ["web"]);
        assert_eq!(parse_config_hosts("Host=web\r\nHost = db"), ["web", "db"]);
        assert_eq!(parse_config_hosts("Host \"my server\" web"), ["my server", "web"]);
        let commented = "Host web   # production\nHost db #x\nHost a#b \"#c\"";
        assert_eq!(parse_config_hosts(commented), ["web", "db", "a#b", "#c"]);
        assert!(parse_config_hosts("Hostname=x\nHost").is_empty());
        assert_eq!(
            parse_config_hosts("Host github.com gitlab.com work-git\nHost web"),
            ["work-git", "web"]
        );
    }

    #[test]
    fn refs_compare_by_kind_and_identity() {
        assert_eq!(profile("x"), profile("x"));
        assert_ne!(profile("x"), SshRef::ConfigHost { host: "x".into() });
    }

    #[test]
    fn targets_list_profiles_then_aliases_with_a_trimmed_init_command() {
        let profiles = [
            with(base(), "initCommand", json!("  cd /srv  ")),
            json!({"id": "p2", "name": "blank", "host": "h", "initCommand": "   "}),
        ];
        let targets = target_list(&profiles, &["db".to_string()]);
        assert_eq!(targets[0].reference, profile("p1"));
        assert_eq!(targets[0].init_command.as_deref(), Some("cd /srv"));
        assert_eq!(targets[1].init_command, None);
        let db = SshRef::ConfigHost { host: "db".into() };
        assert_eq!(targets[2], Target { reference: db, name: "db".into(), init_command: None });
    }

    #[test]
    fn a_spawn_carries_the_password_and_key_but_never_changes_the_argv_for_them() {
        let stored = spawn(with(base(), "passwordEnc", json!("abc=="))).unwrap();
        let mut want = KEEPALIVE_ARGS.to_vec();
        want.push("example.com");
        assert_eq!(stored.args, want);
        assert_eq!((stored.label.as_str(), stored.password_enc.as_deref()), ("web", Some("abc==")));
        let host = SshRef::ConfigHost { host: "web".into() };
        let alias = resolve_spawn(&host, &[], None, None, &no_key).unwrap();
        assert_eq!((alias.password_enc, alias.args.last().unwrap().as_str()), (None, "web"));
        let keyed = with(base(), "identityFile", json!("~/.ssh/work"));
        let keyed = spawn(with(keyed, "passwordEnc", json!("x"))).unwrap();
        assert_eq!(keyed.identity_file.as_deref(), Some("~/.ssh/work"));
        assert_eq!(spawn(base()).unwrap().identity_file, None);
    }

    #[test]
    fn keep_alive_runs_in_tmux_only_with_a_valid_session_id() {
        let ka = with(base(), "keepAlive", json!(true));
        let profiles = std::slice::from_ref(&ka);
        let tmux =
            resolve_spawn(&profile("p1"), profiles, Some("abc12345"), None, &no_key).unwrap();
        assert!(tmux.args.contains(&"-t".to_string()));
        assert!(tmux.args.join(" ").contains("-o ConnectTimeout=15"));
        let n = tmux.args.len();
        assert_eq!(tmux.args[n - 2], "example.com");
        assert_eq!(Some(&tmux.args[n - 1]), keep_alive_command("abc12345").as_ref());
        for (p, id) in [(base(), Some("abc12345")), (ka.clone(), None), (ka, Some("BAD ID"))] {
            let args = resolve_spawn(&profile("p1"), &[p], id, None, &no_key).unwrap().args;
            assert_eq!(args.last().unwrap(), "example.com");
            assert!(!args.contains(&"-t".to_string()));
        }
    }

    /// #1185: the whole string is pinned; the test after this one runs it where there is a shell.
    #[test]
    fn the_keep_alive_wrapper_is_exactly_this_one_liner() {
        let want = concat!(
            "sh -c 'PATH=$PATH:<folders>; command -v tmux >/dev/null 2>&1 && ",
            "{ s=<session>; tmux has-session -t $s 2>/dev/null || ",
            "{ tmux has-session -t <former> 2>/dev/null && s=<former>; }; ",
            "tmux has-session -t $s 2>/dev/null && ",
            "echo \"[Trunkr]\" \"Re-attached to the running tmux session.\"; ",
            "exec tmux new-session -A -s $s; }",
            " || { echo \"[Trunkr] tmux not found on this server: this terminal is not kept.\"; ",
            "exec \"${SHELL:-sh}\" -l; }'"
        )
        .replace("<folders>", PROGRAM_FOLDERS)
        .replace("<session>", &format!("{TMUX_PREFIX}abc12345"))
        .replace("<former>", &format!("{OLD_TMUX_PREFIX}abc12345"));
        let cmd = keep_alive_command("abc12345").unwrap();
        assert_eq!(cmd, want);
        assert_eq!(cmd.matches('\'').count(), 2);
        assert!(!cmd.contains(REATTACH_MARKER));
        let long = "a".repeat(17);
        for bad in ["", "ABC12345", "ab c", "x'; rm -rf", "ab.cd", long.as_str(), "abc"] {
            assert_eq!(keep_alive_command(bad), None, "{bad}");
        }
    }

    /// The wrapper on a host whose tmux runs the sessions `running`: the last thing it asks tmux
    /// for, and whether it said that it re-attached.
    #[cfg(unix)]
    fn keep_alive_on_a_host(running: &str) -> (String, bool) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tmux = dir.path().join("tmux");
        let script = "#!/bin/sh\n\
            [ \"$1\" = has-session ] || { echo \"ran $*\"; exit 0; }\n\
            for s in $RUNNING; do [ \"$s\" = \"$3\" ] && exit 0; done; exit 1\n";
        std::fs::write(&tmux, script).unwrap();
        std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap());
        let out = std::process::Command::new("sh")
            .args(["-c", &keep_alive_command("abc12345").unwrap()])
            .env("PATH", path)
            .env("RUNNING", running)
            .output()
            .unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        (said.lines().last().unwrap_or_default().to_owned(), said.contains(REATTACH_MARKER))
    }

    /// A session that runs on under the app's former name is attached, unless there is one under
    /// the new name; without either a new one starts, under the new name.
    #[cfg(unix)]
    #[test]
    fn a_session_of_the_former_name_is_attached_first() {
        let (new, former) =
            (format!("{TMUX_PREFIX}abc12345"), format!("{OLD_TMUX_PREFIX}abc12345"));
        let ran = |name: &str| format!("ran new-session -A -s {name}");
        assert_eq!(keep_alive_on_a_host("other"), (ran(&new), false));
        assert_eq!(keep_alive_on_a_host(&former), (ran(&former), true));
        assert_eq!(keep_alive_on_a_host(&new), (ran(&new), true));
        assert_eq!(keep_alive_on_a_host(&format!("{former} {new}")), (ran(&new), true));
    }

    /// The words of the script a pane in a server's folder runs there.
    fn project_script(folder: &str, claude: Option<ForClaude>) -> Option<String> {
        let command = project_command("abc12345", &InFolder { folder, claude })?;
        let word = command.strip_prefix("exec sh -c 'eval \"$(printf %b \"$1\")\"' sh '")?;
        let mut bytes = Vec::new();
        let mut rest = word.strip_suffix('\'')?.as_bytes();
        while let Some((&b, tail)) = rest.split_first() {
            let octal = (b == b'\\').then(|| std::str::from_utf8(&tail[1..4]).unwrap());
            bytes.push(octal.map_or(b, |o| u8::from_str_radix(o, 8).unwrap()));
            rest = if octal.is_some() { &tail[4..] } else { tail };
        }
        Some(String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn a_pane_in_a_servers_folder_runs_in_tmux_there() {
        let mut note = There { key: "0a1b".into(), text: Some("It's $(x)\nhere".into()) };
        let settings = ("claude-status.json", "{\"a\":\"'\"}");
        let claude = ForClaude { settings, note: Some(&note) };
        let script = project_script("/srv/it's $(x)", Some(claude)).unwrap();
        let vars = format!(
            "d='/srv/it'\\''s $(x)' n=trunkr-abc12345 o={OLD_TMUX_PREFIX}abc12345 \
             h=$HOME/.trunkr f=claude-status.json s=@trunkr c='{{\"a\":\"'\\''\"}}'\n\
             k=0a1b w=1 m='It'\\''s $(x)\nhere'\nPATH=$PATH:{PROGRAM_FOLDERS}\n"
        );
        // The rest of it is the same for every pane.
        let rest = script.strip_prefix(&vars).expect(&script);
        assert!(rest.starts_with("\nsay()"), "{rest}");
        assert!(!rest.contains("@NOTE") && !rest.contains("@TMUX"), "a gap is not filled");
        note.text = None;
        let claude = ForClaude { settings, note: Some(&note) };
        let script = project_script("/srv", Some(claude)).unwrap();
        assert!(script.contains("\nk=0a1b w= m=''\n"), "what is there stays");
        assert!(script.ends_with(rest));
        for bad in ["", "srv", "/srv/../etc", "/srv\n", "~/x"] {
            assert_eq!(project_script(bad, None), None, "{bad:?}");
        }
        let p = with(with(base(), "initCommand", json!("cd /tmp")), "keepAlive", json!(false));
        let place = InFolder { folder: "/srv/api", claude: None };
        let look = |reference: &SshRef, id: Option<&str>, place: &InFolder| {
            resolve_spawn(reference, std::slice::from_ref(&p), id, Some(place), &no_key)
        };
        let there = look(&profile("p1"), Some("abc12345"), &place).unwrap();
        let command = project_command("abc12345", &place).unwrap();
        assert_eq!(there.args.last(), Some(&command), "whatever its keep-alive says");
        assert!(there.args.contains(&"-t".to_owned()));
        assert!(there.args.contains(&"RemoteCommand=none".to_owned()));
        assert_eq!(there.init_command, None);
        // No session to come back to, no folder, no saved profile: no start in another place.
        assert_eq!(look(&profile("p1"), None, &place), None);
        assert_eq!(
            look(&profile("p1"), Some("abc12345"), &InFolder { folder: "x", ..place }),
            None
        );
        let host = SshRef::ConfigHost { host: "box".into() };
        assert_eq!(look(&host, Some("abc12345"), &place), None);
        assert!(
            folder_refusal(&host, "/srv").is_some_and(|why| why.starts_with("Only a server saved"))
        );
        assert!(folder_refusal(&profile("p1"), "x").is_some());
        assert_eq!(folder_refusal(&profile("p1"), "/srv"), None);
    }

    /// [`project_command`] on a host with a tmux that says what it is asked for. It runs the
    /// sessions `running`, each with a state of its agent.
    #[cfg(unix)]
    fn in_folder_on_a_host(
        home: &std::path::Path,
        folder: &str,
        running: &str,
        note: Option<&str>,
    ) -> String {
        use std::os::unix::fs::PermissionsExt;
        let tmux = home.join("tmux");
        let script = "#!/bin/sh\n\
            case $1 in\n\
            has-session) for s in $RUNNING; do [ \"$s\" = \"$3\" ] && exit 0; done; exit 1;;\n\
            show-options) echo \"state of $4\";;\n\
            set-option) echo \"$*\" >>\"$HOME/set\";;\n\
            *) echo \"ran $* in $(pwd)\";;\n\
            esac\n";
        std::fs::write(&tmux, script).unwrap();
        std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
        let note = There { key: "0a1b".into(), text: note.map(str::to_owned) };
        let settings = ("claude-status.json", "{\"it's\":1}");
        let place = InFolder { folder, claude: Some(ForClaude { settings, note: Some(&note) }) };
        let out = std::process::Command::new("sh")
            .args(["-c", &project_command("abc12345", &place).unwrap()])
            .env("PATH", format!("{}:{}", home.display(), std::env::var("PATH").unwrap()))
            .env("HOME", home)
            .env("RUNNING", running)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_session_starts_in_its_folder_once_and_is_attached_after_its_state() {
        use std::os::unix::fs::PermissionsExt;
        let keep = tempfile::tempdir().unwrap();
        let home = keep.path().canonicalize().unwrap();
        let folder = home.join("it's $(touch made) #{pid};");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.to_str().unwrap();
        let starts = "ran -u new-session -s trunkr-abc12345";
        let options = "; set-option status off ; set-option set-titles on ; set-option \
                       set-titles-string #T ; set-option -q allow-passthrough on ; set-option -q \
                       @trunkr-note 0a1b in";
        assert_eq!(
            in_folder_on_a_host(&home, folder, "trunkr-other", Some("It's $(x)\nhere")),
            format!("{starts} {options} {folder}\n")
        );
        let status = home.join(".trunkr/claude-status.json");
        assert_eq!(std::fs::read_to_string(&status).unwrap(), "{\"it's\":1}\n");
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&status), mode(status.parent().unwrap())), (0o600, 0o700));
        let note = home.join(".trunkr/note-0a1b.md");
        let held = || std::fs::read_to_string(&note).unwrap_or_default();
        assert_eq!((held().as_str(), mode(&note)), ("It's $(x)\nhere\n", 0o600));
        // Under either name of the app: the state comes before the screen.
        for name in [TMUX_PREFIX, OLD_TMUX_PREFIX].map(|prefix| format!("{prefix}abc12345")) {
            // A note not known now stays as it is, also where the session runs on.
            let said = in_folder_on_a_host(&home, folder, &name, None);
            assert_eq!(held(), "It's $(x)\nhere\n");
            let set = std::fs::read_to_string(home.join("set")).unwrap();
            assert!(set.ends_with(&format!("-t {name}: @trunkr-note 0a1b\n")), "{set}");
            let want = format!(
                "{REATTACH_MARKER} to the running tmux session.\n\
                 \u{1b}]777;trunkr;state of {name}:\u{7}ran -u attach-session -t {name} in "
            );
            assert!(said.starts_with(&want), "{said:?}");
        }
        // A changed one is there for the next agent of a session that runs on, one taken away goes.
        let running = format!("{TMUX_PREFIX}abc12345");
        in_folder_on_a_host(&home, folder, &running, Some("New"));
        assert_eq!(held(), "New\n");
        in_folder_on_a_host(&home, folder, &running, Some(""));
        assert!(!note.exists());
        // A link in its place is replaced, what it leads to is left.
        std::fs::write(home.join("mine"), "mine").unwrap();
        std::os::unix::fs::symlink(home.join("mine"), &note).unwrap();
        in_folder_on_a_host(&home, folder, &running, Some("New"));
        assert!(!note.is_symlink() && held() == "New\n");
        assert_eq!(std::fs::read_to_string(home.join("mine")).unwrap(), "mine");
        // Not there: said before tmux takes the screen and again in it, by a shell at home.
        let gone = format!("{folder}/gone;");
        let said = in_folder_on_a_host(&home, &gone, "", None);
        assert!(said.starts_with(&format!("{NO_FOLDER_MARKER}: {gone}\n\u{1b}]777;")), "{said:?}");
        assert!(said.contains(&format!("{starts} sh -c printf")), "{said:?}");
        assert!(said.ends_with(&format!(" in {}\n", home.display())), "{said:?}");
        // Nothing is written through a link.
        std::fs::remove_dir_all(home.join(".trunkr")).unwrap();
        std::fs::create_dir(home.join("else")).unwrap();
        std::os::unix::fs::symlink(home.join("else"), home.join(".trunkr")).unwrap();
        let said = in_folder_on_a_host(&home, folder, "", Some("New"));
        let refused = "[Trunkr] Could not write the project note to ~/.trunkr";
        let refused = format!("{refused}\n{NO_SETTINGS_MARKER}status.json\n");
        assert!(said.starts_with(&refused), "{said:?}");
        assert_eq!(std::fs::read_dir(home.join("else")).unwrap().count(), 0);
        assert!(!home.join("made").exists() && !std::path::Path::new(folder).join("made").exists());
    }

    /// #1042: one rule at every sink, with the reason in words.
    #[test]
    fn the_field_rule_refuses_with_its_reason() {
        let check = |key: &str, v: &str| field_error(&with(base(), key, json!(v)));
        let flag = Some("Values must not start with \"-\"".to_string());
        assert_eq!(check("host", "-oProxyCommand=calc"), flag);
        assert_eq!(check("user", "-l"), flag);
        assert_eq!(check("identityFile", "-x"), flag);
        let control = Some("Values must not contain control characters".to_string());
        assert_eq!(check("host", "a\nb"), control);
        assert_eq!(check("user", "a\u{7f}"), control);
        let space = Some("Host must not contain spaces".to_string());
        assert_eq!(check("host", "a b"), space);
        assert_eq!(check("host", "a\u{3000}b"), space);
        assert_eq!(check("user", "John Doe"), None);
        assert_eq!(check("user", "a\"b").as_deref(), Some("User must not contain quotes"));
        let quote = check("identityFile", "C:/k -oX \"y\"");
        assert_eq!(quote.as_deref(), Some("Key path must not contain quotes"));
        assert_eq!(check("identityFile", "C:/Users/John Doe/.ssh/id"), None);
        let shares =
            [r"\\host\share\id", "//host/share/id", r"~/\\host\share\id", r"\\?\UNC\h\s\i"];
        for unc in shares {
            let refused = check("identityFile", unc);
            assert_eq!(refused.as_deref(), Some("Key path must be on this device"), "{unc}");
        }
        assert_eq!(check("identityFile", "~/.ssh/id"), None);
        let typed = field_error(&with(base(), "host", json!(5)));
        assert_eq!(typed.as_deref(), Some("Host, user and key path must be text"));
        assert!(unsafe_fields(&with(base(), "extraOptions", json!(["ProxyCommand=sh"]))));
        assert!(!unsafe_fields(&base()));
        assert_eq!(spawn(with(base(), "host", json!("a b"))), None);
    }

    /// #740: a key file that is a folder on this device is no key; one that is not here, or a
    /// path this device cannot look at, is no folder.
    #[test]
    fn a_folder_is_no_key_file() {
        let home = std::path::Path::new(if cfg!(windows) { r"C:\Users\me" } else { "/home/me" });
        let key = |k: &str| with(base(), "identityFile", json!(k));
        let dir = |p: &std::path::Path| p.ends_with(".ssh");
        assert_eq!(key_folder_problem(&key("~/.ssh"), home, dir), Some(KEY_FOLDER));
        assert_eq!(key_folder_problem(&key("~/.ssh/id"), home, dir), None);
        assert_eq!(
            key_folder_problem(&base(), home, |_: &std::path::Path| true),
            None,
            "no key file"
        );
        assert_eq!(
            key_folder_problem(&key("%d/.ssh"), home, |_: &std::path::Path| true),
            None,
            "a token"
        );
    }

    /// #740: ssh decodes an `ssh://` address's user before it logs in, so the rule reads what
    /// ssh will: a saved address whose user decodes to what the rule refuses starts no ssh.
    #[test]
    fn an_address_is_checked_as_ssh_decodes_it() {
        let host = |v: &str| field_error(&with(base(), "host", json!(v)));
        let shell = "User must not contain shell characters once decoded";
        assert_eq!(host("ssh://%60id%60@box").as_deref(), Some(shell));
        assert_eq!(host("ssh://a%3Bid@box:2222").as_deref(), Some(shell));
        assert_eq!(
            host("ssh://%22x@box").as_deref(),
            Some("User must not contain quotes once decoded")
        );
        let control = "Values must not contain control characters once decoded";
        assert_eq!(host("ssh://a%0Ab@box").as_deref(), Some(control));
        let flag = "Values must not start with \"-\" once decoded";
        assert_eq!(host("ssh://%2DoProxyCommand=x@box").as_deref(), Some(flag));
        assert_eq!(
            host("ssh://a+-x@box").as_deref(),
            Some("User must not have \"-\" after a space once decoded")
        );
        // What ssh reads and this could not (#747): refused whole.
        let unread = Some("The ssh:// address must be user@host:port");
        for odd in [
            "ssh://%60id%60@box:ssh",
            "ssh://%60id%60@box:+22",
            "ssh://%60id%60%FF@box",
            "ssh://%60id%60%C0%80@box",
            "ssh://a%3Bid%80@box:2222",
        ] {
            assert_eq!(host(odd).as_deref(), unread, "{odd}");
        }
        let split = with(with(base(), "host", json!("box:ssh")), "user", json!("ssh://%60id%60"));
        assert_eq!(field_error(&split).as_deref(), unread);
        // The address can start in the user field too.
        let in_user = field_error(&with(
            with(base(), "host", json!("box")),
            "user",
            json!("ssh://%24%28id%29"),
        ));
        assert_eq!(in_user.as_deref(), Some(shell));
        // A plain address connects as before.
        let fine = [
            "ssh://me@box",
            "ssh://me@box:2222",
            "ssh://John%20Doe@box:2222/",
            "ssh://John+Doe@box",
            "ssh://DOMAIN%5Cuser@box",
            "ssh://box",
        ];
        for fine in fine {
            assert_eq!(host(fine), None, "{fine}");
            assert!(spawn(with(base(), "host", json!(fine))).is_some(), "{fine}");
        }
    }

    /// #169: with `ProxyJump`, ssh writes the host into a ProxyCommand that `/bin/sh` runs
    /// (`ssh -W '[%h]:%p' <hop>`); OpenSSH 9.6 refuses shell characters there, an older one not.
    #[test]
    fn a_host_with_shell_characters_is_refused_at_every_sink() {
        let jump = with(base(), "extraOptions", json!(["ProxyJump=bastion"]));
        assert_eq!(field_error(&jump), None);
        assert!(spawn(jump.clone()).is_some());
        let shell = Some("Host must not contain shell characters".to_string());
        for host in ["h'$(touch${IFS}/tmp/pwned)'", "h;id", "h`id`", "h|id", "h&id", "h$(id)"] {
            let p = with(jump.clone(), "host", json!(host));
            assert_eq!(field_error(&p), shell, "{host:?}");
            assert_eq!(spawn(p), None, "{host:?}");
            let alias = SshRef::ConfigHost { host: host.into() };
            assert_eq!(resolve_spawn(&alias, &[], None, None, &no_key), None, "{host:?}");
        }
        // An alias also gets the rest of OpenSSH's host rule: no whitespace, no control character.
        // A quoted alias with blanks would reach Windows' flattened command line as three ssh
        // arguments, the middle one an option (#272).
        for host in ["h x", "h\tx", "h\nx", "\"x -oProxyCommand=probe-marker.exe y\"", "\"x\""] {
            let alias = SshRef::ConfigHost { host: host.into() };
            assert_eq!(resolve_spawn(&alias, &[], None, None, &no_key), None, "{host:?}");
        }
        let user = with(jump, "user", json!("u$(id)"));
        assert_eq!(field_error(&user).as_deref(), Some("User must not contain shell characters"));
    }

    #[test]
    fn update_replaces_the_profile_and_keeps_or_drops_the_password() {
        let list = [with(base(), "passwordEnc", json!("old=="))];
        let patch = |enc: Option<Option<&'static str>>| ProfilePatch {
            name: " web2 ",
            host: "example.com",
            user: Some("root"),
            port: Some(2222),
            password_enc: enc,
            ..ProfilePatch::default()
        };
        let want = json!({"id": "p1", "name": "web2", "host": "example.com", "user": "root",
            "port": 2222, "passwordEnc": "old=="});
        assert_eq!(update_profile(&list, "p1", &patch(None))[0], want);
        assert!(update_profile(&list, "p1", &patch(Some(None)))[0].get("passwordEnc").is_none());
        let replaced = update_profile(&list, "p1", &patch(Some(Some("new=="))));
        assert_eq!(replaced[0]["passwordEnc"], "new==");
        assert_eq!(update_profile(&list, "zzz", &patch(None)), list);
        let bad = ProfilePatch { host: "-oProxyCommand=x", ..patch(None) };
        assert_eq!(update_profile(&list, "p1", &bad), list);
        let refused = ["ProxyCommand=sh".to_string()];
        let bad_option = ProfilePatch { extra_options: &refused, ..patch(None) };
        assert_eq!(update_profile(&list, "p1", &bad_option), list);
        let jump = ["ProxyJump=b".to_string()];
        let jump_patch = ProfilePatch { extra_options: &jump, ..patch(None) };
        let with_jump = update_profile(&list, "p1", &jump_patch);
        assert_eq!(with_jump[0]["extraOptions"], json!(["ProxyJump=b"]));
        assert!(update_profile(&with_jump, "p1", &patch(None))[0].get("extraOptions").is_none());
    }

    #[test]
    fn a_duplicate_keeps_every_field_under_a_free_copy_name() {
        let src = with(base(), "passwordEnc", json!("abc=="));
        let src = with(src, "extraOptions", json!(["Compression=yes"]));
        let copy = json!({"id": "p2", "name": "web (copy)", "host": "h"});
        let dup = duplicate_profile(&[src.clone(), copy], "p1", "n").unwrap();
        assert_eq!((dup["id"].clone(), dup["name"].clone()), (json!("n"), json!("web (copy 2)")));
        assert_eq!(dup["passwordEnc"], src["passwordEnc"]);
        assert_eq!(dup["extraOptions"], src["extraOptions"]);
        assert_eq!(duplicate_profile(&[src], "zzz", "n"), None);
        assert_eq!(copy_name("web", &["WEB (Copy)", "web (copy 2)"]), "web (copy 3)");
        assert_eq!(copy_name("  web ", &[]), "web (copy)");
    }

    #[test]
    fn extra_options_come_first_and_a_refused_one_refuses_the_profile() {
        let opts = json!(["-o ServerAliveInterval=60", "-J ops@bastion"]);
        let p = with(with(base(), "extraOptions", opts), "port", json!(2222));
        let mut want = vec!["-o", "ServerAliveInterval=60", "-o", "ProxyJump=ops@bastion"];
        want.extend(KEEPALIVE_ARGS);
        want.extend(["-p", "2222", "example.com"]);
        assert_eq!(spawn(p).unwrap().args, strings(&want));
        let refused = [
            json!(["-oProxyCommand=sh"]),
            json!(["Compression=yes", "LocalCommand=x"]),
            json!("Compression=yes"),
            json!([7]),
        ];
        for bad in refused {
            let p = with(base(), "extraOptions", bad.clone());
            assert!(unsafe_fields(&p) && field_error(&p).is_some(), "{bad}");
            assert_eq!(spawn(p), None, "{bad}");
        }
        let ok = spawn(with(base(), "extraOptions", json!(["Compression=yes"]))).unwrap();
        assert!(!ok.proxy_jump);
        let jump = with(base(), "extraOptions", json!(["-J bastion"]));
        assert!(spawn(with(jump, "passwordEnc", json!("x"))).unwrap().proxy_jump);
    }

    /// #387: the per-profile forwards of #22 are gone. A `forwards` key left in a stored profile
    /// neither refuses it nor reaches its ssh.
    #[test]
    fn a_leftover_forwards_key_is_ignored() {
        for left in [json!(["-L 8080:db:5432"]), json!(["-R 1:h:1", 5]), json!("-D 1")] {
            let p = with(base(), "forwards", left.clone());
            assert_eq!(field_error(&p), None, "{left}");
            let args = spawn(p).unwrap().args.join(" ");
            assert!(!args.contains("-L") && !args.contains("-R") && !args.contains("-D"), "{args}");
            assert!(!args.contains("ExitOnForwardFailure"), "{args}");
        }
    }

    #[test]
    fn an_adhoc_ref_is_checked_again_and_carries_nothing_but_the_destination() {
        let d = Destination { host: "127.0.0.1".into(), user: Some("u".into()), port: Some(1) };
        let adhoc = resolve_spawn(&SshRef::Adhoc(d), &[], None, None, &present).unwrap();
        let mut want = KEEPALIVE_ARGS.to_vec();
        want.extend(["-p", "1", "u@127.0.0.1"]);
        assert_eq!(adhoc.args, want);
        assert_eq!(adhoc.label, "u@127.0.0.1:1");
        assert_eq!((adhoc.password_enc, adhoc.identity_file), (None, None));
        let bad = SshRef::Adhoc(Destination { host: "-oX=y".into(), user: None, port: None });
        assert_eq!(resolve_spawn(&bad, &[], None, None, &no_key), None);
        assert!(spawn_refusal(&bad, &[]).starts_with("This SSH address is not valid"));
    }

    #[test]
    fn the_refusal_says_why() {
        let gone = spawn_refusal(&profile("zzz"), &[base()]);
        assert_eq!(
            gone,
            "This server is no longer in Settings. Pick another connection for this pane"
        );
        let bad_option = with(base(), "extraOptions", json!(["-o ProxyCommand=sh"]));
        let option = spawn_refusal(&profile("p1"), &[bad_option]);
        let want = "This server has an option Trunkr does not run (SSH option not allowed: \
                    ProxyCommand). Edit it in Settings";
        assert_eq!(option, want);
        let fields = spawn_refusal(&profile("p1"), &[with(base(), "host", json!("-x"))]);
        assert!(fields.starts_with("This server's host, user or key path"));
        let shared = with(base(), "identityFile", json!("//host/share/id"));
        let share = spawn_refusal(&profile("p1"), &[shared]);
        assert_eq!(share, "This server's key is on a network share. Edit it in Settings");
    }

    #[test]
    fn groups_resolve_prune_update_and_duplicate() {
        let profiles = [base(), json!({"id": "p2", "name": "db", "host": "db"})];
        let group = json!({"id": "g1", "name": "DC", "memberIds": ["p2", "gone", "p1"]});
        let (members, missing) = resolve_group(&group, &profiles);
        let ids: Vec<&Value> = members.iter().map(|p| &p["id"]).collect();
        assert_eq!((ids, missing), (vec![&json!("p2"), &json!("p1")], 1));
        let other = json!({"id": "g2", "name": "Other", "memberIds": ["p2"], "x": 1});
        let pruned = prune_group_members(&[group.clone(), other.clone()], "p1");
        assert_eq!(pruned[0]["memberIds"], json!(["p2", "gone"]));
        assert_eq!(pruned[1], other);
        let one = std::slice::from_ref(&group);
        let updated = update_group(one, "g1", " DC2 ", &["p1".to_string()]);
        assert_eq!(updated[0], json!({"id": "g1", "name": "DC2", "memberIds": ["p1"]}));
        assert_eq!(update_group(one, "zzz", "X", &[]), one);
        let dup = duplicate_group(&[group], "g1", "g9").unwrap();
        let want = json!({"id": "g9", "name": "DC (copy)", "memberIds": ["p2", "gone", "p1"]});
        assert_eq!(dup, want);
    }
}

#[cfg(test)]
mod ref_tests {
    use super::{Destination, SshRef, Target, identity_file_on_disk, label, ref_refusal};
    use crate::wizard::ssh_ref_json;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn a_leaf_ssh_reads_back_what_a_pick_writes() {
        let refs = [
            SshRef::Profile { id: "p1".into() },
            SshRef::ConfigHost { host: "box".into() },
            SshRef::Adhoc(Destination { host: "h".into(), user: Some("u".into()), port: Some(22) }),
            SshRef::Adhoc(Destination { host: "::1".into(), user: None, port: None }),
        ];
        for r in refs {
            assert_eq!(SshRef::from_json(&ssh_ref_json(&r)), Some(r));
        }
    }

    #[test]
    fn a_leaf_ssh_of_another_shape_is_refused_not_repaired() {
        for v in [
            json!({"kind": "adhoc", "host": ""}),
            json!({"kind": "adhoc", "host": "h", "user": ""}),
            json!({"kind": "adhoc", "host": "h", "user": 7}),
            json!({"kind": "adhoc", "host": "h", "port": 0}),
            json!({"kind": "adhoc", "host": "h", "port": 65536}),
            json!({"kind": "adhoc", "host": "h", "port": 22.5}),
            json!({"kind": "adhoc", "host": "h", "port": "22"}),
            json!({"kind": "profile"}),
            json!({"kind": "nope", "id": "p"}),
            json!({"profileId": "p"}),
            json!("box"),
        ] {
            assert_eq!(SshRef::from_json(&v), None, "{v}");
        }
        assert!(ref_refusal(&json!({"kind": "adhoc", "port": 0})).starts_with("This SSH address"));
        assert!(ref_refusal(&json!({"kind": "x"})).starts_with("This server is no longer"));
    }

    #[test]
    fn a_pane_shows_its_targets_name_else_the_host() {
        let web = SshRef::Profile { id: "p1".into() };
        let targets = [Target { reference: web.clone(), name: "web".into(), init_command: None }];
        assert_eq!(label(&web, &targets), "web");
        assert_eq!(label(&SshRef::Profile { id: "gone".into() }, &targets), "ssh");
        assert_eq!(label(&SshRef::ConfigHost { host: "box".into() }, &targets), "box");
        let d = Destination { host: "h".into(), user: Some("u".into()), port: Some(2222) };
        assert_eq!(label(&SshRef::Adhoc(d), &targets), "u@h:2222");
    }

    #[test]
    fn a_key_counts_when_it_or_its_pub_is_here() {
        let home = if cfg!(windows) { Path::new("C:\\Users\\u") } else { Path::new("/home/u") };
        let has = |want: &'static str| move |p: &Path| p == home.join(want);
        assert!(identity_file_on_disk("~/.ssh/id", home, has(".ssh/id")));
        assert!(identity_file_on_disk("~/.ssh/id", home, has(".ssh/id.pub")));
        assert!(!identity_file_on_disk("~/.ssh/id", home, has(".ssh/other")));
        let abs = home.join("k");
        assert!(identity_file_on_disk(abs.to_str().unwrap(), home, |p: &Path| p == abs));
        // A Mac's path: on Windows, ssh reads it on the current drive, taken as the home's (#550).
        let mac = if cfg!(windows) { r"C:\Users\me\.ssh\id" } else { "/Users/me/.ssh/id" };
        assert!(identity_file_on_disk("/Users/me/.ssh/id", home, |p: &Path| p == Path::new(mac)));
        assert!(!identity_file_on_disk("/Users/me/.ssh/id", home, |_: &Path| false));
        // Relative, a token, nothing: no.
        for file in [".ssh/id", "~/.ssh/%h", ""] {
            assert!(!identity_file_on_disk(file, home, |_: &Path| true), "{file}");
        }
        // A network path is never looked at: the look itself would contact that host.
        for file in [r"\\host\share\id", "//host/share/id", r"~/\\host\share\id"] {
            let look = |_: &Path| -> bool { panic!("{file} was looked at") };
            assert!(!identity_file_on_disk(file, home, look), "{file}");
        }
    }

    #[test]
    fn a_public_key_picked_is_the_private_one_beside_it() {
        use super::private_key;
        let home = if cfg!(windows) { Path::new("C:\\Users\\u") } else { Path::new("/home/u") };
        let id = home.join(".ssh/id");
        let (key, public) = (id.to_str().unwrap(), format!("{}.pub", id.to_str().unwrap()));
        let has_id = |p: &Path| p == id;
        assert_eq!(private_key(&public, home, has_id), key);
        assert_eq!(private_key("~/.ssh/id.pub", home, has_id), "~/.ssh/id");
        // No private key beside it, or not a public one: as it is.
        assert_eq!(private_key(&public, home, |_: &Path| false), public);
        assert_eq!(private_key(key, home, has_id), key);
        // A network path is never looked at.
        let look = |_: &Path| -> bool { panic!("looked at") };
        assert_eq!(private_key(r"\\host\share\id.pub", home, look), r"\\host\share\id.pub");
    }

    #[test]
    fn the_target_menu_lists_local_the_own_address_and_every_target() {
        use super::{MenuChoice, menu_choices};
        let web = SshRef::Profile { id: "p1".into() };
        let box_ = SshRef::ConfigHost { host: "box".into() };
        let targets = [
            Target { reference: web.clone(), name: "web".into(), init_command: None },
            Target { reference: box_, name: "box".into(), init_command: None },
        ];
        let names = |c: &[MenuChoice]| -> Vec<(String, bool)> {
            c.iter().map(|c| (c.name.clone(), c.current)).collect()
        };
        let local = menu_choices(None, &targets);
        assert_eq!(
            names(&local),
            [(crate::here!(Begin).into(), true), ("web".into(), false), ("box".into(), false)]
        );
        assert_eq!(local[1].target, Some(json!({"kind": "profile", "id": "p1"})));
        let on_web = menu_choices(Some(&json!({"kind": "profile", "id": "p1"})), &targets);
        assert_eq!(
            names(&on_web)[..2],
            [(crate::here!(Begin).into(), false), ("web".into(), true)]
        );
        let adhoc = json!({"kind": "adhoc", "host": "h", "user": "u"});
        let typed = menu_choices(Some(&adhoc), &targets);
        assert_eq!(typed[1], MenuChoice { target: Some(adhoc), name: "u@h".into(), current: true });
        assert_eq!(typed.len(), 4);
        // One that does not read is still the pane's own.
        let bad = json!({"kind": "adhoc", "host": "h", "port": 0});
        let own = menu_choices(Some(&bad), &targets);
        assert_eq!(own[1], MenuChoice { target: Some(bad), name: "h:0".into(), current: true });
        assert!(!own[0].current);
    }

    #[test]
    fn a_long_target_menu_lists_the_own_and_the_recent_ones() {
        use super::{MENU_ALL_MAX, MENU_RECENT_MAX, menu_targets};
        use crate::picker::{push_mru, ssh_key};
        let many: Vec<Target> = (0..12)
            .map(|i| Target {
                reference: SshRef::Profile { id: format!("p{i}") },
                name: format!("host{i}"),
                init_command: None,
            })
            .collect();
        let names = |t: &[Target]| -> Vec<String> { t.iter().map(|t| t.name.clone()).collect() };
        // Up to the limit: all of them, as before.
        let (few, more) = menu_targets(None, &many[..MENU_ALL_MAX], &[]);
        assert_eq!((few.len(), more), (MENU_ALL_MAX, false));
        // Past it: the own first, then the most recent, at most MENU_RECENT_MAX of them; a stale
        // key and the own one again are skipped.
        let mut mru: Vec<String> = (1..=7).map(|i| format!("ssh:p:p{i}")).collect();
        mru.insert(1, "ssh:p:gone".into());
        mru.insert(2, "ssh:p:p9".into());
        let own = json!({"kind": "profile", "id": "p9"});
        let (short, more) = menu_targets(Some(&own), &many, &mru);
        assert!(more);
        assert_eq!(names(&short), ["host9", "host1", "host2", "host3", "host4", "host5"]);
        assert_eq!(short.len(), 1 + MENU_RECENT_MAX);
        // A local pane, nothing used yet: none, and the way to all of them.
        assert_eq!(menu_targets(None, &many, &[]), (Vec::new(), true));
        // A pick in the picker leads the list next time.
        let picked = push_mru(&mru, &ssh_key(&many[11].reference));
        assert_eq!(names(&menu_targets(None, &many, &picked).0)[0], "host11");
    }

    #[test]
    fn a_pick_of_the_own_target_switches_nothing() {
        use super::is_own_target;
        let web = json!({"kind": "profile", "id": "p1"});
        assert!(is_own_target(Some(&web), &json!({"id": "p1", "kind": "profile"})));
        assert!(!is_own_target(Some(&web), &json!({"kind": "profile", "id": "p2"})));
        assert!(!is_own_target(None, &web));
        // One that does not read is still the pane's own.
        let bad = json!({"kind": "adhoc", "host": "h", "port": 0});
        assert!(is_own_target(Some(&bad), &bad));
    }

    #[test]
    fn switching_says_what_restarts_and_what_is_typed() {
        use super::switch_confirm;
        let ends = "npm run dev stops.";
        assert_eq!(switch_confirm(None, Some("ls"), ends).0, "Back to local terminal");
        let (title, body, ok) = switch_confirm(Some("web"), None, ends);
        assert_eq!((title.as_str(), ok.as_str()), ("Connect via SSH", "Connect"));
        assert_eq!(body, "This restarts the terminal on \u{201c}web\u{201d}. npm run dev stops.");
        let idle = switch_confirm(Some("web"), None, "").1;
        assert_eq!(idle, "This restarts the terminal on \u{201c}web\u{201d}.");
        let typed = switch_confirm(Some("web"), Some("htop"), ends).1;
        assert!(typed.ends_with("typed on the server after login."), "{typed}");
        assert!(!switch_confirm(Some("web"), Some("  "), ends).1.contains("typed"));
    }
}
