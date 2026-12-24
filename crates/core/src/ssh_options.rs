//! Extra ssh options on a profile (#851; Electron's `src/shared/ssh-extra-options.ts` at
//! 1d9af70f): `-o Key=Value` and `-J <jump>`. A profile syncs to every device, so only an
//! allowlist of keys is accepted that make ssh run nothing locally (no ProxyCommand,
//! LocalCommand, PKCS11Provider, …), move no destination or remote command, and weaken no host-key
//! check; an allowlist fails closed when OpenSSH grows an option. Every accepted option is
//! normalized to one `Key=Value`, which goes after its own `-o`: it can never be read as a flag or
//! as the destination. OpenSSH keeps the first value it gets, so these go ahead of Manifold's own
//! defaults and a user's value wins.

use crate::js::js_space;
use crate::ssh::parse_destination;
use serde_json::Value;

/// Most options a profile may carry: far more than any real one needs, a bound on a synced list.
pub const MAX_OPTIONS: usize = 32;
/// Longer than any real algorithm list (OpenSSH's whole default KexAlgorithms is ~250).
const OPTION_MAX_LEN: usize = 512;

type Rule = fn(&str) -> bool;

/// Keyed case-insensitively (as ssh reads them); the name is how an option is stored.
const ALLOWED: [(&str, Rule); 25] = [
    // Algorithms: the "old network gear" case.
    ("Ciphers", algorithms),
    ("MACs", algorithms),
    ("KexAlgorithms", algorithms),
    ("HostKeyAlgorithms", append_algorithms),
    ("PubkeyAcceptedAlgorithms", algorithms),
    ("PubkeyAcceptedKeyTypes", algorithms),
    ("CASignatureAlgorithms", algorithms),
    ("RequiredRSASize", integer),
    // Liveness and connecting, a correction of Manifold's own ServerAlive* defaults included.
    ("ServerAliveInterval", integer),
    ("ServerAliveCountMax", integer),
    ("TCPKeepAlive", yes_no),
    ("ConnectTimeout", integer),
    ("ConnectionAttempts", integer),
    ("Compression", yes_no),
    ("AddressFamily", address_family),
    // Authentication choices: all between methods ssh has, none runs anything.
    ("PreferredAuthentications", methods),
    ("NumberOfPasswordPrompts", integer),
    ("IdentitiesOnly", yes_no),
    ("PasswordAuthentication", yes_no),
    ("KbdInteractiveAuthentication", yes_no),
    ("ChallengeResponseAuthentication", yes_no),
    ("PubkeyAuthentication", yes_no),
    ("GSSAPIAuthentication", yes_no),
    ("LogLevel", log_level),
    // A jump host: the one option here that makes ssh start another ssh (see `jump`).
    ("ProxyJump", jump),
];

/// Names and wildcards, comma-separated, behind an optional `+`, `-` or `^` (append, remove,
/// prepend).
fn algorithms(v: &str) -> bool {
    let list = v.strip_prefix(['+', '-', '^']).unwrap_or(v);
    list.split(',').all(|n| !n.is_empty() && n.chars().all(algorithm_char))
}

fn algorithm_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "@._*?-".contains(c)
}

/// HostKeyAlgorithms only appends (`+ssh-rsa`): replacing or trimming the list can leave out the
/// key type known_hosts holds for the host, which would then look new.
fn append_algorithms(v: &str) -> bool {
    v.starts_with('+') && algorithms(v)
}

fn integer(v: &str) -> bool {
    (1..=6).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
}

fn yes_no(v: &str) -> bool {
    v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("no")
}

fn address_family(v: &str) -> bool {
    ["any", "inet", "inet6"].contains(&v.to_lowercase().as_str())
}

const LOG_LEVELS: [&str; 9] =
    ["quiet", "fatal", "error", "info", "verbose", "debug", "debug1", "debug2", "debug3"];

fn log_level(v: &str) -> bool {
    LOG_LEVELS.contains(&v.to_lowercase().as_str())
}

fn methods(v: &str) -> bool {
    v.split(',').all(|m| !m.is_empty() && m.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
}

/// A DNS name, an IPv4 address or a Unix account name: nothing `/bin/sh` treats specially.
fn jump_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// ssh writes the hops unquoted into a ProxyCommand that `/bin/sh` runs, so a hop is held to the
/// characters a host and a user name need. Brackets (an IPv6 literal with a port) only in the last
/// hop, which ssh hands over parsed: in an earlier one the shell would glob-expand them.
fn jump_hop(hop: &str, last: bool) -> bool {
    if !last && hop.contains(['[', ']']) {
        return false;
    }
    let Some(d) = parse_destination(hop) else { return false };
    let hex = |c: char| c.is_ascii_hexdigit() || ":.".contains(c);
    let ipv6 = d.host.contains(':') && d.host.chars().all(hex);
    (jump_name(&d.host) || ipv6) && d.user.as_deref().is_none_or(jump_name)
}

fn jump(v: &str) -> bool {
    if v.eq_ignore_ascii_case("none") {
        return true;
    }
    let hops: Vec<&str> = v.split(',').collect();
    hops.iter().enumerate().all(|(i, hop)| jump_hop(hop, i + 1 == hops.len()))
}

/// One option in any accepted spelling (`-o Key=Value`, `-oKey=Value`, `Key=Value`, `Key Value`,
/// `-J hops`) as its canonical `Key=Value`, or why it is refused.
fn parse_option(raw: &str) -> Result<String, String> {
    let text = raw.trim_matches(js_space);
    let mut head: String = text.chars().take(40).collect();
    if head.len() < text.len() {
        head.push('…');
    }
    let not_an_option = || format!("Not an SSH option: {head}");
    let too_long = text.encode_utf16().count() > OPTION_MAX_LEN;
    if text.is_empty() || too_long || text.chars().any(|c| c.is_ascii_control()) {
        return Err(not_an_option());
    }
    let (key, value) = match text.strip_prefix("-J") {
        Some(hops) => ("ProxyJump", hops.trim_matches(js_space)),
        None => {
            let body = text.strip_prefix("-o").map_or(text, |b| b.trim_matches(js_space));
            let split = (!body.starts_with('-')).then(|| split_key_value(body)).flatten();
            split.ok_or_else(not_an_option)?
        }
    };
    let Some(&(name, ok)) = ALLOWED.iter().find(|(n, _)| n.eq_ignore_ascii_case(key)) else {
        return Err(format!("SSH option not allowed: {key}"));
    };
    // No allowed value needs whitespace, a quote or a backslash, and ssh would read them in a way
    // no rule here checked; every rule's charset excludes them already, this keeps a looser one
    // added later from letting one through.
    let odd = |c: char| js_space(c) || "\"'\\".contains(c);
    if value.is_empty() || value.chars().any(odd) || !ok(value) {
        return Err(format!("Invalid value for {name}"));
    }
    Ok(format!("{name}={value}"))
}

/// `Key=Value`, `Key = Value` or `Key Value`, the key letters and digits.
fn split_key_value(body: &str) -> Option<(&str, &str)> {
    let end = body.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(body.len());
    let (key, rest) = body.split_at(end);
    let spaced = rest.trim_start_matches(js_space);
    let value = match spaced.strip_prefix('=') {
        Some(v) => v.trim_start_matches(js_space),
        None if spaced.len() < rest.len() => spaced,
        None => return None,
    };
    (!key.is_empty()).then_some((key, value))
}

/// The canonical `Key=Value` of one option, or `None` when it is refused.
pub fn normalize(raw: &str) -> Option<String> {
    parse_option(raw).ok()
}

/// Why one option is refused, in words a form can show; `None` when it is accepted.
pub fn problem(raw: &str) -> Option<String> {
    parse_option(raw).err()
}

/// The stored list as it arrives (from this app's form, a peer through Settings Sync, or a
/// hand-edited config), checked as untrusted: absent is fine, anything but a list of accepted
/// options refuses the whole profile at every spawn. Nothing is trimmed: a profile without the
/// option it needed (a jump host, an algorithm) is a different connection.
pub fn list_problem(list: Option<&Value>) -> Option<String> {
    let list = list?;
    let Some(items) = list.as_array() else { return Some("SSH options are not a list".into()) };
    if items.len() > MAX_OPTIONS {
        return Some("Too many SSH options".into());
    }
    for item in items {
        let Some(raw) = item.as_str() else { return Some("SSH options are not a list".into()) };
        if let Some(p) = problem(raw) {
            return Some(p);
        }
    }
    None
}

/// The argv for a profile's options: `-o`, `Key=Value` each. A refused element is skipped here too,
/// should a caller ever forget the profile check that runs first.
pub fn args(list: Option<&Value>) -> Vec<String> {
    let items = list.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let normalized = items.iter().take(MAX_OPTIONS).filter_map(|i| i.as_str().and_then(normalize));
    normalized.flat_map(|kv| ["-o".to_string(), kv]).collect()
}

/// Whether the options name a real jump host (`ProxyJump=none` is none).
pub fn has_proxy_jump(list: Option<&Value>) -> bool {
    args(list)
        .iter()
        .filter_map(|a| a.strip_prefix("ProxyJump="))
        .any(|v| !v.eq_ignore_ascii_case("none"))
}

/// The form field: one option per line, blank lines ignored, stored canonical. The first refused
/// line is the error.
pub fn parse_text(text: &str) -> Result<Vec<String>, String> {
    // CRLF, LF and a lone CR all end a line, as in Electron.
    let trimmed = text.split(['\r', '\n']).map(|l| l.trim_matches(js_space));
    let lines: Vec<&str> = trimmed.filter(|l| !l.is_empty()).collect();
    if lines.len() > MAX_OPTIONS {
        return Err("Too many SSH options".into());
    }
    lines.into_iter().map(parse_option).collect()
}

/// The stored list back into the form field; a hand-edited non-list shows as empty.
pub fn text(list: Option<&Value>) -> String {
    let items = list.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn n(raw: &str) -> Option<String> {
        normalize(raw)
    }

    #[test]
    fn reads_every_accepted_spelling_into_one_key_value() {
        let kex = "+diffie-hellman-group14-sha1";
        let ciphers = "aes128-ctr,aes256-gcm@openssh.com";
        let jump = "a.example.com,ops@[2001:db8::1]:22";
        let same = |kv: &str| (kv.to_string(), kv.to_string());
        let cases = [
            (format!("-o KexAlgorithms={kex}"), format!("KexAlgorithms={kex}")),
            ("-oHostKeyAlgorithms=+ssh-rsa".into(), "HostKeyAlgorithms=+ssh-rsa".into()),
            same("ServerAliveInterval=60"),
            ("  serveraliveinterval 60  ".into(), "ServerAliveInterval=60".into()),
            ("ConnectTimeout = 5".into(), "ConnectTimeout=5".into()),
            (format!("-o Ciphers={ciphers}"), format!("Ciphers={ciphers}")),
            same("PubkeyAcceptedAlgorithms=-ssh-rsa*"),
            ("-o PreferredAuthentications=pubkey".into(), "PreferredAuthentications=pubkey".into()),
            ("-J bastion".into(), "ProxyJump=bastion".into()),
            ("-Jops@bastion:2222".into(), "ProxyJump=ops@bastion:2222".into()),
            (format!("-J {jump}"), format!("ProxyJump={jump}")),
            same("ProxyJump=none"),
            ("compression yes".into(), "Compression=yes".into()),
        ];
        for (raw, want) in cases {
            assert_eq!(n(&raw), Some(want), "{raw}");
        }
    }

    #[test]
    fn refuses_every_option_that_runs_or_loads_something_in_every_spelling() {
        let commands = [
            "ProxyCommand=nc %h %p",
            "ProxyCommand=sh",
            "LocalCommand=touch /tmp/x",
            "PermitLocalCommand=yes",
            "KnownHostsCommand=/bin/true",
            "PKCS11Provider=/tmp/evil.so",
            "SecurityKeyProvider=/tmp/evil.so",
            "XAuthLocation=/tmp/evil",
            "ProxyUseFdpass=yes",
        ];
        for kv in commands {
            let (k, v) = kv.split_once('=').unwrap();
            let lower = format!("{}={v}", k.to_lowercase());
            let forms =
                [format!("-o {kv}"), format!("-o{kv}"), kv.to_string(), format!("{k} {v}"), lower];
            for form in forms {
                assert_eq!(n(&form), None, "{form}");
            }
        }
    }

    #[test]
    fn refuses_what_moves_the_destination_or_weakens_host_keys() {
        let refused = [
            "HostName=evil.example.com",
            "User=root",
            "Port=2222",
            "RemoteCommand=id",
            "RequestTTY=no",
            "SessionType=none",
            "StrictHostKeyChecking=no",
            "UserKnownHostsFile=/dev/null",
            "HostKeyAlias=github.com",
            "CheckHostIP=no",
            "UpdateHostKeys=yes",
            "ForkAfterAuthentication=yes",
            "StdinNull=yes",
            "GlobalKnownHostsFile=/dev/null",
            "VerifyHostKeyDNS=yes",
        ];
        for kv in refused {
            assert_eq!(n(&format!("-o {kv}")), None, "{kv}");
        }
    }

    #[test]
    fn refuses_other_flags_destinations_and_commands() {
        let refused = [
            "-p 22",
            "-v",
            "-L 8080:localhost:80",
            "-F /tmp/cfg",
            "-i /k/id",
            "--",
            "-A",
            "-t",
            "-oProxyJump",
            "example.com",
            "root@example.com",
            "uptime",
            "",
            "   ",
            "-o",
            "-J",
            "Include=/tmp/x",
            "Match=all",
            "Host=x",
        ];
        for raw in refused {
            assert_eq!(n(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn refuses_odd_values() {
        let refused = [
            "KexAlgorithms=a b".to_string(),
            "-o KexAlgorithms=\"+ssh-rsa\"".to_string(),
            "ServerAliveInterval=60\n-oProxyCommand=sh".to_string(),
            "ServerAliveInterval=6\u{0}0".to_string(),
            format!("Ciphers={}", "a".repeat(600)),
            "ServerAliveInterval=abc".to_string(),
            "Compression=maybe".to_string(),
            "ServerAliveInterval=".to_string(),
        ];
        for raw in refused {
            assert_eq!(n(&raw), None, "{raw:?}");
        }
    }

    #[test]
    fn a_jump_hop_is_a_plain_host_and_user() {
        let refused = [
            "a;b",
            "a$(id)",
            "`id`",
            "a|b",
            "a&b",
            "\"x\"",
            "'x'",
            "a>b",
            "-oProxyCommand=sh",
            "ops@-h",
            "-bastion",
            "u@x@y;z",
            "a,,b",
            ",a",
            "a,",
            "h:0",
            "h:70000",
            "[::1",
            "ssh://host",
            "a\\b",
            "a%h",
        ];
        for hop in refused {
            assert_eq!(n(&format!("-J {hop}")), None, "{hop}");
            assert_eq!(n(&format!("ProxyJump={hop}")), None, "{hop}");
        }
        // Brackets only in the last hop: in an earlier one the shell would glob them.
        for v in ["[::1]:22,bob@h", "a,[2001:db8::1]:22,b", "bob@[::1]:2222,h"] {
            assert_eq!(n(&format!("-J {v}")), None, "{v}");
        }
        assert_eq!(n("-J h,bob@[::1]:2222").as_deref(), Some("ProxyJump=h,bob@[::1]:2222"));
        assert_eq!(n("-J [::1]:22").as_deref(), Some("ProxyJump=[::1]:22"));
        assert_eq!(n("-J ::1,bob@h").as_deref(), Some("ProxyJump=::1,bob@h"));
    }

    #[test]
    fn host_key_algorithms_only_append() {
        for v in ["ssh-rsa", "-ssh-ed25519", "^ssh-rsa", "ssh-ed25519,ssh-rsa"] {
            assert_eq!(n(&format!("-o HostKeyAlgorithms={v}")), None, "{v}");
        }
        let append = n("-o HostKeyAlgorithms=+ssh-rsa,ssh-dss");
        assert_eq!(append.as_deref(), Some("HostKeyAlgorithms=+ssh-rsa,ssh-dss"));
        let replace = n("-o PubkeyAcceptedAlgorithms=ssh-ed25519");
        assert_eq!(replace.as_deref(), Some("PubkeyAcceptedAlgorithms=ssh-ed25519"));
        let remove = n("-o KexAlgorithms=-diffie-hellman-group1-sha1");
        assert_eq!(remove.as_deref(), Some("KexAlgorithms=-diffie-hellman-group1-sha1"));
    }

    #[test]
    fn the_problem_names_the_key_or_says_it_is_no_option() {
        let p = |raw: &str| problem(raw);
        let refused = p("-o ProxyCommand=sh");
        assert_eq!(refused.as_deref(), Some("SSH option not allowed: ProxyCommand"));
        assert_eq!(p("-p 22").as_deref(), Some("Not an SSH option: -p 22"));
        // #938: cut, it ends in "…".
        let long = p("-i C:/Users/someone/projects/keys/id_ed25519_server");
        assert_eq!(
            long.as_deref(),
            Some("Not an SSH option: -i C:/Users/someone/projects/keys/id_ed2…")
        );
        let invalid = p("ServerAliveInterval=abc");
        assert_eq!(invalid.as_deref(), Some("Invalid value for ServerAliveInterval"));
        assert_eq!(p("-J a;b").as_deref(), Some("Invalid value for ProxyJump"));
        assert_eq!(p("-o ServerAliveInterval=60"), None);
    }

    #[test]
    fn a_stored_list_is_checked_as_untrusted() {
        let lp = |v: Value| list_problem(Some(&v));
        assert_eq!(list_problem(None), None);
        assert_eq!(lp(json!([])), None);
        assert_eq!(lp(json!(["KexAlgorithms=+diffie-hellman-group14-sha1", "-J bastion"])), None);
        for bad in [json!("ServerAliveInterval=60"), json!({"0": "x"}), json!(null), json!([60])] {
            assert_eq!(lp(bad.clone()).as_deref(), Some("SSH options are not a list"), "{bad}");
        }
        let one_bad = lp(json!(["Compression=yes", "ProxyCommand=sh"]));
        assert_eq!(one_bad.as_deref(), Some("SSH option not allowed: ProxyCommand"));
        let many = |k: usize| Value::from(vec!["Compression=yes"; k]);
        assert_eq!(lp(many(MAX_OPTIONS + 1)).as_deref(), Some("Too many SSH options"));
        assert_eq!(lp(many(MAX_OPTIONS)), None);
    }

    #[test]
    fn each_option_becomes_the_value_of_its_own_dash_o() {
        let kex = "-o KexAlgorithms=+diffie-hellman-group14-sha1";
        let list = json!([kex, "-J ops@bastion:2222", "compression yes"]);
        let want = [
            "-o",
            "KexAlgorithms=+diffie-hellman-group14-sha1",
            "-o",
            "ProxyJump=ops@bastion:2222",
            "-o",
            "Compression=yes",
        ];
        assert_eq!(args(Some(&list)), want);
        let mixed = json!(["Compression=yes", "-oProxyCommand=sh", "example.com", 42]);
        assert_eq!(args(Some(&mixed)), ["-o", "Compression=yes"]);
        assert!(args(None).is_empty());
        assert!(args(Some(&json!("-oProxyCommand=sh"))).is_empty());
    }

    #[test]
    fn a_jump_host_is_a_real_one_only() {
        assert!(has_proxy_jump(Some(&json!(["-J bastion"]))));
        assert!(!has_proxy_jump(Some(&json!(["ProxyJump=none"]))));
        assert!(!has_proxy_jump(Some(&json!(["ProxyJump=NONE"]))));
        assert!(!has_proxy_jump(Some(&json!(["Compression=yes"]))));
        assert!(!has_proxy_jump(None));
        assert!(!has_proxy_jump(Some(&json!(["ProxyJump=a;b"]))));
    }

    #[test]
    fn the_form_field_reads_and_writes_one_option_per_line() {
        let text_in = "-J bastion\r\n\r\n  -o KexAlgorithms=+diffie-hellman-group14-sha1  \n";
        let want = ["ProxyJump=bastion", "KexAlgorithms=+diffie-hellman-group14-sha1"];
        assert_eq!(parse_text(text_in), Ok(want.map(String::from).to_vec()));
        assert_eq!(parse_text("Compression=yes\rTCPKeepAlive=no").unwrap().len(), 2);
        assert_eq!(parse_text("   "), Ok(vec![]));
        let bad = parse_text("Compression=yes\n-o ProxyCommand=sh");
        assert_eq!(bad, Err("SSH option not allowed: ProxyCommand".to_string()));
        let too_many = vec!["Compression=yes"; MAX_OPTIONS + 1].join("\n");
        assert_eq!(parse_text(&too_many), Err("Too many SSH options".to_string()));
        let stored = json!(["ProxyJump=bastion", "Compression=yes"]);
        assert_eq!(text(Some(&stored)), "ProxyJump=bastion\nCompression=yes");
        assert_eq!(text(None), "");
        assert_eq!(text(Some(&json!("junk"))), "");
    }
}
