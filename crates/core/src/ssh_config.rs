//! A connection resolved the way the pane's own ssh resolves it (Electron's
//! `src/shared/ssh-config-resolve.ts` at 1d9af70f): `ssh -G <the pane's arguments>` prints the
//! fully evaluated config, one `keyword value` per line, and this reads it. No process runs here;
//! the caller runs ssh and hands the text in.
//!
//! What the parser rests on, measured on Windows' and Git's OpenSSH: Git's ssh prints `User` with a
//! capital U; booleans come as `yes`/`no` or `true`/`false`; several known-hosts files share one
//! unquoted line; identity files are printed unexpanded (`~/.ssh/id_rsa`, `%d/…`); Windows prints
//! `__PROGRAMDATA__\ssh/…`, Git's ssh MSYS paths (`/c/Users/…`).

use crate::js::js_space;

/// What a path from ssh's config is read against.
#[derive(Clone, Debug, Default)]
pub struct PathEnv {
    pub windows: bool,
    pub home: String,
    pub program_data: Option<String>,
    /// The local account name, what `%u` means; without it a `%u` path is dropped.
    pub username: Option<String>,
}

/// What ssh's `%h` and `%r` mean for one connection.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tokens<'a> {
    pub hostname: Option<&'a str>,
    pub user: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrictHostKeys {
    Yes,
    No,
    Ask,
    AcceptNew,
}

/// `ssh -G`, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConfig {
    pub hostname: String,
    /// `""` when ssh named none; the caller decides the default.
    pub user: String,
    pub port: u16,
    pub identity_files: Vec<String>,
    pub identities_only: bool,
    pub identity_agent: Option<String>,
    /// `IdentityAgent none`: switched off for this host, not merely unset.
    pub identity_agent_disabled: bool,
    /// In the user's order; `None` for ssh's default order.
    pub preferred_authentications: Option<Vec<String>>,
    pub user_known_hosts_files: Vec<String>,
    pub global_known_hosts_files: Vec<String>,
    pub strict_host_key_checking: StrictHostKeys,
    pub hash_known_hosts: bool,
    pub host_key_alias: Option<String>,
    pub proxy_jump: Option<String>,
    pub proxy_command: Option<String>,
    pub connect_timeout_sec: Option<u64>,
    pub password_auth: bool,
    pub kbd_interactive_auth: bool,
    pub pubkey_auth: bool,
    pub server_alive_interval_sec: u64,
    pub server_alive_count_max: u64,
}

impl SshConfig {
    /// Whether the connection goes through another host first: a ProxyJump or a ProxyCommand,
    /// from the command line or from the user's ssh_config.
    pub fn has_hop(&self) -> bool {
        self.proxy_jump.is_some() || self.proxy_command.is_some()
    }
}

const PROGRAMDATA_TOKEN: &str = "__PROGRAMDATA__";
/// JavaScript's largest safe integer, the bound Electron reads numbers to.
const MAX_SAFE: u64 = (1 << 53) - 1;

fn trim_separators(p: &str) -> &str {
    p.trim_end_matches(['/', '\\'])
}

/// Native Windows separators, doubles collapsed, except a leading `\\` (a UNC share or a pipe).
fn windows_separators(p: &str) -> String {
    let s = p.replace('/', "\\");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if !(c == '\\' && out.ends_with('\\')) {
            out.push(c);
        }
    }
    if s.starts_with("\\\\") { format!("\\{out}") } else { out }
}

/// ssh's `%` tokens: `%d` home, `%u` local user, `%r` remote user, `%h` remote host, `%%` a `%`.
/// `None` when any other (or one without a value here) remains: such a path names a file this
/// cannot know, and a guess would point at the wrong key or trust store rather than at none.
fn expand_tokens(p: &str, env: &PathEnv, t: Tokens) -> Option<String> {
    let mut out = String::with_capacity(p.len());
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let value = match chars.next() {
            Some('%') => Some("%"),
            Some('d') => Some(env.home.as_str()),
            Some('u') => env.username.as_deref(),
            Some('r') => t.user,
            Some('h') => t.hostname,
            _ => None,
        };
        out.push_str(value.filter(|v| !v.is_empty())?);
    }
    Some(out)
}

/// `/c/…` or `/cygdrive/c/…`: the drive letter and what follows it.
fn msys_drive(s: &str) -> Option<(char, &str)> {
    let t = s.strip_prefix('/')?;
    let t = t.strip_prefix("cygdrive/").unwrap_or(t);
    let mut chars = t.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str();
    (rest.is_empty() || rest.starts_with('/')).then_some((letter, rest))
}

/// One path from ssh's config as a native path; `None` for one that cannot be resolved here:
/// - `%` tokens expanded (an unknown one drops it), an unexpanded `${ENV}` dropped;
/// - a leading `~` is `home`, `~otheruser/…` is dropped;
/// - on Windows `__PROGRAMDATA__` → `program_data`, an MSYS drive path → `C:\…`, `/` → `\`, doubles
///   collapsed. A POSIX-absolute path without a drive (`/etc/ssh/…` from Git's ssh) is dropped: it
///   is relative to the MSYS root, which native code cannot locate.
pub fn normalize_ssh_path(p: &str, env: &PathEnv, t: Tokens) -> Option<String> {
    if p.is_empty() || p.contains("${") {
        return None;
    }
    let mut s = expand_tokens(p, env, t)?;
    let win = env.windows;
    if s == "~" || s.starts_with("~/") || (win && s.starts_with("~\\")) {
        s = format!("{}{}", trim_separators(&env.home), &s[1..]);
    } else if s.starts_with('~') {
        return None;
    }
    if !win {
        return Some(s);
    }
    if let Some(rest) = s.strip_prefix(PROGRAMDATA_TOKEN) {
        let program_data = env.program_data.as_deref().filter(|d| !d.is_empty())?;
        s = format!("{}{rest}", trim_separators(program_data));
    }
    if let Some((letter, rest)) = msys_drive(&s) {
        let rest = if rest.is_empty() { "/" } else { rest };
        s = format!("{}:{rest}", letter.to_ascii_uppercase());
    } else if s.starts_with('/') && !s.starts_with("//") {
        return None;
    }
    Some(windows_separators(&s))
}

/// A one-line list of paths. ssh joins them with a space and quotes nothing, so a space inside a
/// path looks like a separator: a word that does not start like a path continues the one before.
/// That reads `C:\Users\John Doe/.ssh/known_hosts` right, where splitting would trust keys into the
/// wrong file. A relative second entry would be glued on; ssh's own defaults are always absolute.
fn split_path_list(value: &str, win: bool) -> Vec<String> {
    if value == "none" {
        return Vec::new();
    }
    let starts_path = |w: &str| {
        let b = w.as_bytes();
        let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        w.starts_with(['~', '/', '%'])
            || (win && (w.starts_with('\\') || drive || w.starts_with(PROGRAMDATA_TOKEN)))
    };
    let mut out: Vec<String> = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        let gap = rest.len() - rest.trim_start_matches(js_space).len();
        let (spaces, tail) = rest.split_at(gap);
        let end = tail.find(js_space).unwrap_or(tail.len());
        let (word, after) = tail.split_at(end);
        rest = after;
        if word.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if !starts_path(word) => {
                last.push_str(spaces);
                last.push_str(word);
            }
            _ => out.push(word.to_string()),
        }
    }
    out
}

fn parse_bool(v: Option<&str>, fallback: bool) -> bool {
    match v.map(str::to_ascii_lowercase).as_deref() {
        Some("yes" | "true") => true,
        Some("no" | "false") => false,
        _ => fallback,
    }
}

fn parse_uint(v: Option<&str>, min: u64, max: u64) -> Option<u64> {
    let v = v.filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))?;
    v.parse::<u64>().ok().filter(|n| (min..=max).contains(n))
}

fn parse_strict(v: Option<&str>) -> StrictHostKeys {
    match v.map(str::to_ascii_lowercase).as_deref() {
        Some("yes" | "true") => StrictHostKeys::Yes,
        Some("no" | "false" | "off") => StrictHostKeys::No,
        Some("accept-new") => StrictHostKeys::AcceptNew,
        // `ask` and anything unknown: the safe default, which still asks before trusting a key.
        _ => StrictHostKeys::Ask,
    }
}

/// A value ssh prints as `none` (or leaves out) is unset.
fn optional(v: Option<&str>) -> Option<String> {
    v.filter(|v| !v.is_empty() && *v != "none").map(str::to_string)
}

/// `ssh -G` output, read. `None` without a `hostname` or with a port outside 1–65535: there is
/// nothing to connect to.
pub fn parse_ssh_g(output: &str, env: &PathEnv) -> Option<SshConfig> {
    let mut single: Vec<(String, &str)> = Vec::new();
    let mut identity_raw: Vec<&str> = Vec::new();
    for line in output.split(['\r', '\n']).map(|l| l.trim_matches(js_space)) {
        // Electron's `(.*)$` stops at U+2028 and U+2029 as at a line break: such a line is skipped.
        if line.contains(['\u{2028}', '\u{2029}']) {
            continue;
        }
        let Some(end) = line.find(js_space) else { continue };
        let (key, value) = (line[..end].to_ascii_lowercase(), &line[end..]);
        let value = value.trim_start_matches([' ', '\t']);
        if value.len() == line.len() - end {
            continue; // the separator is not a space or a tab
        }
        // identityfile repeats, one line per file; every other keyword appears once, first wins.
        if key == "identityfile" {
            identity_raw.push(value);
        } else if !single.iter().any(|(k, _)| *k == key) {
            single.push((key, value));
        }
    }
    let get = |key: &str| single.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
    let hostname = get("hostname").filter(|h| !h.is_empty())?;
    let port = parse_uint(get("port"), 1, 65535)? as u16;
    let user = get("user").unwrap_or_default();
    let t = Tokens { hostname: Some(hostname), user: Some(user) };
    let path = |p: &str| normalize_ssh_path(p, env, t);
    let path_list = |v: Option<&str>| -> Vec<String> {
        let list = v.map(|v| split_path_list(v, env.windows)).unwrap_or_default();
        list.iter().filter_map(|p| path(p.as_str())).collect()
    };
    let raw_agent = get("identityagent");
    // `SSH_AUTH_SOCK` means "read the environment variable": the caller's job, not a path.
    let agent = optional(raw_agent).filter(|a| a != "SSH_AUTH_SOCK").and_then(|a| path(&a));
    let methods = optional(get("preferredauthentications")).map(|m| {
        m.split(',')
            .map(|x| x.trim_matches(js_space).to_lowercase())
            .filter(|x| !x.is_empty())
            .collect()
    });
    let kbd = get("kbdinteractiveauthentication");
    let kbd = kbd.or_else(|| get("challengeresponseauthentication"));
    Some(SshConfig {
        hostname: hostname.to_string(),
        user: user.to_string(),
        port,
        identity_files: identity_raw.iter().filter_map(|p| path(p)).collect(),
        identities_only: parse_bool(get("identitiesonly"), false),
        identity_agent: agent,
        identity_agent_disabled: raw_agent == Some("none"),
        preferred_authentications: methods,
        user_known_hosts_files: path_list(get("userknownhostsfile")),
        global_known_hosts_files: path_list(get("globalknownhostsfile")),
        strict_host_key_checking: parse_strict(get("stricthostkeychecking")),
        hash_known_hosts: parse_bool(get("hashknownhosts"), false),
        host_key_alias: optional(get("hostkeyalias")),
        proxy_jump: optional(get("proxyjump")),
        // Everything after the keyword, inner spaces kept: it is a command line.
        proxy_command: optional(get("proxycommand")),
        // ConnectTimeout 0 is ssh's "none of its own", the same as unset.
        connect_timeout_sec: parse_uint(get("connecttimeout"), 1, MAX_SAFE),
        password_auth: parse_bool(get("passwordauthentication"), true),
        // OpenSSH before 8.7 printed the same switch as challengeresponseauthentication.
        kbd_interactive_auth: parse_bool(kbd, true),
        // `unbound` / `host-bound` (OpenSSH 8.9+) both offer keys.
        pubkey_auth: parse_bool(get("pubkeyauthentication"), true),
        server_alive_interval_sec: parse_uint(get("serveraliveinterval"), 0, MAX_SAFE).unwrap_or(0),
        server_alive_count_max: parse_uint(get("serveralivecountmax"), 0, MAX_SAFE).unwrap_or(3),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win() -> PathEnv {
        PathEnv {
            windows: true,
            home: r"C:\Users\alex".into(),
            program_data: Some(r"C:\ProgramData".into()),
            username: Some("alex".into()),
        }
    }

    fn linux() -> PathEnv {
        let username = Some("dev".into());
        PathEnv { windows: false, home: "/home/dev".into(), program_data: None, username }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Windows' own OpenSSH (OpenSSH_for_Windows_9.5p2): `ssh -G -p 2222 root@example.com`.
    const WINDOWS_OPENSSH: &str = r"user root
hostname example.com
port 2222
hashknownhosts no
identitiesonly no
kbdinteractiveauthentication yes
passwordauthentication yes
pubkeyauthentication true
stricthostkeychecking ask
serveralivecountmax 3
serveraliveinterval 0
identityfile ~/.ssh/id_rsa
identityfile ~/.ssh/id_ed25519
globalknownhostsfile __PROGRAMDATA__\ssh/ssh_known_hosts __PROGRAMDATA__\ssh/ssh_known_hosts2
userknownhostsfile C:\Users\alex/.ssh/known_hosts C:\Users\alex/.ssh/known_hosts2
connecttimeout none
";

    /// Git-for-Windows' MSYS ssh (OpenSSH_10.2p1), with its capital `User`.
    const GIT_MSYS_SSH: &str = "User root
hostname example.com
port 2222
pubkeyauthentication true
identityfile ~/.ssh/id_rsa
identityfile ~/.ssh/id_ed25519
globalknownhostsfile /etc/ssh/ssh_known_hosts /etc/ssh/ssh_known_hosts2
userknownhostsfile /c/Users/alex/.ssh/known_hosts /c/Users/alex/.ssh/known_hosts2
connecttimeout none
";

    /// A Linux host behind two jump hosts, in ssh -G's own format.
    const LINUX_JUMP: &str = "user deploy
hostname 10.20.0.7
port 22
hashknownhosts yes
identitiesonly yes
identityagent ~/.ssh/agent.sock
kbdinteractiveauthentication no
passwordauthentication no
stricthostkeychecking accept-new
serveralivecountmax 5
serveraliveinterval 15
hostkeyalias web
identityfile ~/.ssh/deploy_ed25519
globalknownhostsfile /etc/ssh/ssh_known_hosts /etc/ssh/ssh_known_hosts2
userknownhostsfile /home/dev/.ssh/known_hosts /home/dev/.ssh/known_hosts2
connecttimeout 10
proxyjump bastion,admin@jump2:2222
proxycommand ssh -W %h:%p gw
";

    #[test]
    fn windows_openssh_paths_become_native() {
        let cfg = parse_ssh_g(WINDOWS_OPENSSH, &win()).unwrap();
        let want = SshConfig {
            hostname: "example.com".into(),
            user: "root".into(),
            port: 2222,
            identity_files: strings(&[
                r"C:\Users\alex\.ssh\id_rsa",
                r"C:\Users\alex\.ssh\id_ed25519",
            ]),
            identities_only: false,
            identity_agent: None,
            identity_agent_disabled: false,
            preferred_authentications: None,
            user_known_hosts_files: strings(&[
                r"C:\Users\alex\.ssh\known_hosts",
                r"C:\Users\alex\.ssh\known_hosts2",
            ]),
            global_known_hosts_files: strings(&[
                r"C:\ProgramData\ssh\ssh_known_hosts",
                r"C:\ProgramData\ssh\ssh_known_hosts2",
            ]),
            strict_host_key_checking: StrictHostKeys::Ask,
            hash_known_hosts: false,
            host_key_alias: None,
            proxy_jump: None,
            proxy_command: None,
            connect_timeout_sec: None,
            password_auth: true,
            kbd_interactive_auth: true,
            pubkey_auth: true,
            server_alive_interval_sec: 0,
            server_alive_count_max: 3,
        };
        assert_eq!(cfg, want);
        let no_program_data = PathEnv { program_data: None, ..win() };
        let cfg = parse_ssh_g(WINDOWS_OPENSSH, &no_program_data).unwrap();
        assert!(cfg.global_known_hosts_files.is_empty());
        assert_eq!(cfg.user_known_hosts_files.len(), 2);
    }

    #[test]
    fn git_msys_paths_become_drive_paths_and_driveless_ones_go() {
        let cfg = parse_ssh_g(GIT_MSYS_SSH, &win()).unwrap();
        assert_eq!((cfg.user.as_str(), cfg.port), ("root", 2222));
        let known = [r"C:\Users\alex\.ssh\known_hosts", r"C:\Users\alex\.ssh\known_hosts2"];
        assert_eq!(cfg.user_known_hosts_files, known);
        assert!(cfg.global_known_hosts_files.is_empty());
        let keys = [r"C:\Users\alex\.ssh\id_rsa", r"C:\Users\alex\.ssh\id_ed25519"];
        assert_eq!(cfg.identity_files, keys);
    }

    #[test]
    fn linux_with_jump_hosts_alias_and_agent() {
        let cfg = parse_ssh_g(LINUX_JUMP, &linux()).unwrap();
        assert!(cfg.has_hop());
        assert_eq!(cfg.identity_files, ["/home/dev/.ssh/deploy_ed25519"]);
        assert_eq!(cfg.identity_agent.as_deref(), Some("/home/dev/.ssh/agent.sock"));
        assert_eq!(cfg.strict_host_key_checking, StrictHostKeys::AcceptNew);
        assert!(cfg.hash_known_hosts && cfg.identities_only);
        assert!(!cfg.password_auth && !cfg.kbd_interactive_auth && cfg.pubkey_auth);
        assert_eq!(cfg.host_key_alias.as_deref(), Some("web"));
        assert_eq!(cfg.proxy_jump.as_deref(), Some("bastion,admin@jump2:2222"));
        assert_eq!(cfg.proxy_command.as_deref(), Some("ssh -W %h:%p gw"));
        assert_eq!(cfg.connect_timeout_sec, Some(10));
        assert_eq!((cfg.server_alive_interval_sec, cfg.server_alive_count_max), (15, 5));
    }

    #[test]
    fn no_host_or_no_valid_port_is_nothing_to_connect_to() {
        assert_eq!(parse_ssh_g("user a\nport 22\n", &linux()), None);
        assert_eq!(parse_ssh_g("hostname h\nport 0\n", &linux()), None);
        assert_eq!(parse_ssh_g("hostname h\nport 70000\n", &linux()), None);
        for bad in ["65536", "22x", "-1", ""] {
            assert_eq!(parse_ssh_g(&format!("hostname h\nport {bad}\n"), &linux()), None, "{bad}");
        }
        assert_eq!(parse_ssh_g("hostname h\nport 65535\n", &linux()).unwrap().port, 65535);
        let first_wins = parse_ssh_g("hostname h\nport 22\nhostname other\n", &linux()).unwrap();
        assert_eq!(first_wins.hostname, "h");
    }

    #[test]
    fn the_agent_reads_none_and_the_environment_apart() {
        let agent = |line: &str| {
            let output = format!("hostname h\nport 22\n{line}");
            parse_ssh_g(&output, &linux()).unwrap()
        };
        let none = agent("identityagent none");
        assert_eq!((none.identity_agent, none.identity_agent_disabled), (None, true));
        let env = agent("identityagent SSH_AUTH_SOCK");
        assert_eq!((env.identity_agent, env.identity_agent_disabled), (None, false));
        let methods = agent("preferredauthentications PublicKey, password");
        assert_eq!(methods.preferred_authentications, Some(strings(&["publickey", "password"])));
    }

    #[test]
    fn a_line_electron_cannot_match_is_skipped() {
        let user = |line: &str| {
            let output = format!("hostname h\nport 22\n{line}\nuser fallback\n");
            parse_ssh_g(&output, &linux()).unwrap().user
        };
        // U+2028 ends `.` in Electron's regex, so the whole line goes, and the later one wins.
        assert_eq!(user("user a\u{2028}b"), "fallback");
        assert_eq!(user("user a\u{2029}b"), "fallback");
        // A separator other than a space or a tab, and a keyword without a value.
        assert_eq!(user("user\u{a0}a"), "fallback");
        assert_eq!(user("user"), "fallback");
        assert_eq!(user("user\t a"), "a");
    }

    #[test]
    fn a_space_inside_a_known_hosts_path_does_not_split_it() {
        let line = r"userknownhostsfile C:\Users\John Doe/.ssh/known_hosts C:\Users\John Doe/k2";
        let cfg = parse_ssh_g(&format!("hostname h\nport 22\n{line}\n"), &win()).unwrap();
        let want = [r"C:\Users\John Doe\.ssh\known_hosts", r"C:\Users\John Doe\k2"];
        assert_eq!(cfg.user_known_hosts_files, want);
    }

    #[test]
    fn paths_are_normalized_as_ssh_would_expand_them() {
        let t = Tokens { hostname: Some("db"), user: Some("root") };
        let n = |p: &str, env: &PathEnv| normalize_ssh_path(p, env, t);
        assert_eq!(n("~/.ssh/x", &linux()).as_deref(), Some("/home/dev/.ssh/x"));
        assert_eq!(n("%d/.ssh/%r@%h", &linux()).as_deref(), Some("/home/dev/.ssh/root@db"));
        assert_eq!(n("/a/%u/%%", &linux()).as_deref(), Some("/a/dev/%"));
        for dropped in ["", "~other/.ssh/x", "%C/x", "${HOME}/x", "/x/%"] {
            assert_eq!(n(dropped, &linux()), None, "{dropped}");
        }
        assert_eq!(n("/cygdrive/d/keys", &win()).as_deref(), Some(r"D:\keys"));
        assert_eq!(n("/c", &win()).as_deref(), Some(r"C:\"));
        assert_eq!(n("/etc/ssh/x", &win()), None);
        assert_eq!(n(r"\\srv\share//x", &win()).as_deref(), Some(r"\\srv\share\x"));
        assert_eq!(n("~\\keys", &win()).as_deref(), Some(r"C:\Users\alex\keys"));
        let no_user = PathEnv { username: None, ..linux() };
        assert_eq!(normalize_ssh_path("/a/%u", &no_user, t), None);
    }

    #[test]
    fn a_hop_from_ssh_config_is_a_hop_and_none_is_not() {
        let base = "hostname prod.example\nport 22\nuser me\n";
        let read = |extra: &str| parse_ssh_g(&format!("{base}{extra}"), &linux()).unwrap();
        assert!(!read("").has_hop());
        assert!(!read("proxyjump none\nproxycommand none\n").has_hop());
        assert!(read("proxyjump bastion\n").has_hop());
        assert!(read("proxycommand ssh -W %h:%p bastion\n").has_hop());
    }
}
