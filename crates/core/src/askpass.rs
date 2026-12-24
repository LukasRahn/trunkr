//! A stored SSH password delivered through `SSH_ASKPASS` (#852 in Electron; its
//! `src/shared/ssh-askpass.ts` at 1d9af70f), the half that decides. With
//! `SSH_ASKPASS_REQUIRE=force` (OpenSSH 8.5+) ssh asks the helper for every prompt instead of the
//! tty: the host-key question, the password, each keyboard-interactive prompt, a key passphrase.
//! The helper is dumb: it hands the prompt to the app's broker and does what it is told, print the
//! secret or relay the prompt to the terminal. Every decision is here.
//!
//! Safer than reading the screen: a MOTD, a remote `sudo` or a nested ssh prints into the pane and
//! never reaches the helper. An answer is only ever this target's own password prompt (or the
//! passphrase of the key file the profile names), once per spawn.

use crate::js::js_space;
use crate::ssh_config::{PathEnv, Tokens, normalize_ssh_path};
use serde_json::{Value, json};

/// `ssh -V` as `(major, minor)`, or `None` when it is no OpenSSH this can read, which means "not
/// supported": an older ssh ignores `SSH_ASKPASS_REQUIRE` and would ask in the pane.
///   `OpenSSH_10.3p1, LibreSSL 3.3.6`, `OpenSSH_for_Windows_9.5p2, LibreSSL 3.4.3`
pub fn parse_openssh_version(output: &str) -> Option<(u32, u32)> {
    output.match_indices("OpenSSH_").find_map(|(at, word)| {
        let before = output[..at].chars().next_back();
        if before.is_some_and(|c| !js_space(c) && c != ',') {
            return None;
        }
        let rest = &output[at + word.len()..];
        let rest = rest.strip_prefix("for_Windows_").unwrap_or(rest);
        let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let n = digits(rest);
        if !(1..=3).contains(&n) {
            return None;
        }
        let minor = rest[n..].strip_prefix('.')?;
        let m = digits(minor).min(3);
        Some((rest[..n].parse().ok()?, minor[..m].parse().ok()?))
    })
}

/// Whether askpass may be used with this ssh: OpenSSH 8.5 (2021) and later. 8.4 already honours
/// `SSH_ASKPASS_REQUIRE`, but it hands a server's keyboard-interactive prompt over bare, without
/// the `(user@host) ` that 8.5 puts first. Then a jump host could ask `alice@target's password: `
/// and get the target's stored password, and a server prompt could switch the echo on. Electron
/// takes 8.4; the difference is deliberate.
pub fn supports_askpass_require(version: Option<(u32, u32)>) -> bool {
    version.is_some_and(|v| v >= (8, 5))
}

/// Who the stored password belongs to, as the pane's own ssh sees it (from its `ssh -G`): the
/// user, the host names ssh can put into its prompt (`HostKeyAlias` when set, the resolved host
/// otherwise), and the profile's key file as ssh spells it in a passphrase prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub user: String,
    pub hosts: Vec<String>,
    pub key_files: Vec<String>,
}

fn push_once(list: &mut Vec<String>, s: String) {
    if !list.contains(&s) {
        list.push(s);
    }
}

/// The target of a pane's ssh. `identity_files` are what its `ssh -G` lists, `profile_key` the
/// key the profile names (raw, as the pane passes `-i`). Only that key's passphrase may be
/// answered (#1140), never one of ssh's default identities: the lease is one-shot, and a default
/// key tried first would get the account password as its passphrase. A profile key ssh does not
/// list (missing here: ssh drops it) is never answered. `None` without a user or a host.
pub fn target(
    user: &str,
    hostname: &str,
    host_key_alias: Option<&str>,
    identity_files: &[String],
    profile_key: Option<&str>,
    env: &PathEnv,
) -> Option<Target> {
    if user.is_empty() || hostname.is_empty() {
        return None;
    }
    let mut hosts = Vec::new();
    for h in std::iter::once(hostname).chain(host_key_alias.filter(|a| !a.is_empty())) {
        push_once(&mut hosts, h.to_string());
        push_once(&mut hosts, h.to_lowercase());
    }
    let t = Tokens { hostname: Some(hostname), user: Some(user) };
    let key = profile_key.and_then(|k| normalize_ssh_path(k, env, t));
    let same = |f: &str, k: &str| {
        let fold = |p: &str| p.replace('/', "\\").to_lowercase();
        if env.windows { fold(f) == fold(k) } else { f == k }
    };
    let mut key_files = Vec::new();
    for f in identity_files.iter().filter(|f| !f.is_empty()) {
        if key.as_deref().is_some_and(|k| same(f.as_str(), k)) {
            push_once(&mut key_files, f.clone());
            if env.windows {
                push_once(&mut key_files, f.replace('\\', "/"));
                push_once(&mut key_files, f.replace('/', "\\"));
            }
        }
    }
    Some(Target { user: user.into(), hosts, key_files })
}

/// ssh's own passphrase prompt (sshconnect2.c, `'%.100s'`), so a long path arrives cut. Cut at 100
/// UTF-16 units, as Electron cuts it. ssh cuts at 100 bytes, so a non-ASCII path that long matches
/// neither form and is relayed, in both apps: never answered wrongly. A cut through a surrogate
/// pair leaves Electron a lone surrogate no prompt matches, so there is no cut form then.
pub(crate) fn passphrase_prompts(file: &str) -> Vec<String> {
    let full = format!("Enter passphrase for key '{file}': ");
    let mut units = 0;
    let cut: String = file
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 100
        })
        .collect();
    if cut.len() == file.len() || cut.encode_utf16().count() < 100 {
        return vec![full];
    }
    vec![full, format!("Enter passphrase for key '{cut}': ")]
}

/// Whether the output ends in a password or passphrase prompt: the colon is the last thing but
/// spaces or tabs ("password: changed yesterday" is prose), and no line ends after it (a banner
/// line ending "password:\n" is not a prompt).
pub fn matches_password_prompt(tail: &str) -> bool {
    let Some(body) = tail.trim_end_matches([' ', '\t']).strip_suffix(':') else { return false };
    let line = body.rsplit(['\r', '\n', ':']).next().unwrap_or_default().to_ascii_lowercase();
    line.contains("password") || line.contains("passphrase")
}

/// A keyboard-interactive prompt that says "password" but asks for another one (a change).
fn not_the_current_password(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    ["new", "retype", "reenter", "re-enter", "again", "confirm", "verify"].iter().any(|w| {
        lower.match_indices(w).any(|(at, _)| {
            let before = lower[..at].chars().next_back().is_none_or(|c| !word(c));
            let after = lower[at + w.len()..].chars().next().is_none_or(|c| !word(c));
            before && after
        })
    })
}

/// Whether `prompt` is the question the stored password answers, for this target and no other:
/// ssh's `<user>@<host>'s password: `; a keyboard-interactive `(<user>@<host>) ` + the server's
/// password prompt (the server chooses that text, so it may call its OTP "Password:" and get the
/// password, but only the server this password is for anyway); or the passphrase prompt of the
/// profile's key. A host-key question, another key, a hop's prompt or a multi-line text is not.
pub fn is_stored_password_prompt(prompt: &str, target: &Target) -> bool {
    if prompt.contains(['\r', '\n']) {
        return false;
    }
    if target.key_files.iter().any(|f| passphrase_prompts(f).iter().any(|p| p == prompt)) {
        return true;
    }
    target.hosts.iter().any(|host| {
        let user = &target.user;
        if prompt == format!("{user}@{host}'s password: ") {
            return true;
        }
        let rest = prompt.strip_prefix(&format!("({user}@{host}) "));
        rest.is_some_and(|r| matches_password_prompt(r) && !not_the_current_password(r))
    })
}

/// Whether a relayed prompt may show what the user types. Hidden is the safe default; only the
/// host-key question (and ssh's re-ask after a bad answer) is no secret and miserable to type
/// blind. A keyboard-interactive prompt is the server's own text, which ssh writes after
/// `(user@host) `: it may contain the same words, so nothing that starts with `(` is shown. Electron
/// shows such a prompt; the difference is deliberate.
pub fn relay_echo(prompt: &str) -> bool {
    !prompt.starts_with('(') && (prompt.contains("(yes/no") || prompt.contains("Please type 'yes'"))
}

/// The title of the dialog that asks ssh's question `prompt` for connection `label` (SFTP, a port
/// forward): the connection first, so a question cannot pass for another one's. A
/// keyboard-interactive prompt (`(user@host) ` in front, the server's text after it; askpass needs
/// an ssh that writes that prefix) never gets the title of one of ssh's own questions: a server
/// asking "Enter passphrase for key" must not look like ssh asking for a key's passphrase.
pub fn question_title(label: &str, prompt: &str, yes_no: bool) -> String {
    let lower = prompt.to_lowercase();
    let what = if prompt.starts_with('(') {
        "Server asks"
    } else if yes_no && lower.contains("authenticity of host") {
        "Unknown host"
    } else if yes_no {
        "Confirm"
    } else if lower.contains("passphrase") {
        "Key passphrase"
    } else if lower.contains("password") {
        "Password"
    } else {
        "SSH asks"
    };
    if label.is_empty() { what.to_owned() } else { format!("{label}: {what}") }
}

/// The lines and characters of ssh's question a dialog shows at most: the host-key question with
/// its list of other names fits, a server's keyboard-interactive text (up to the broker's 16K)
/// cannot push the dialog's buttons away.
const QUESTION_LINES: usize = 16;
const QUESTION_CHARS: usize = 1500;

/// ssh's question as a dialog's text: clamped, and no control or bidi character in any line, so
/// a server's prompt cannot hide or reorder what is read.
pub fn question_body(prompt: &str) -> String {
    let text = prompt.trim();
    let lines: Vec<String> =
        text.lines().take(QUESTION_LINES).map(crate::sftp::visible_name).collect();
    let body = lines.join("\n");
    let cut = text.lines().count() > QUESTION_LINES || body.chars().count() > QUESTION_CHARS;
    let mut body: String = body.chars().take(QUESTION_CHARS).collect();
    if cut {
        body.push('\u{2026}');
    }
    body
}

/// The longest request line the broker reads, in UTF-16 units as Electron counts `line.length`;
/// the real host-key prompt is ~300 characters. The socket reader bounds its bytes itself.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// One request from the helper: `{"token", "prompt", "hint"}`, the hint being ssh's
/// `SSH_ASKPASS_PROMPT` (`confirm`, `none`, or empty for everything else).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub token: String,
    pub prompt: String,
    pub hint: String,
}

/// A request line, or `None`: the socket is local but any process of the user can reach it, so
/// every malformed input is a relay, never an error to reason about. The token is 64 hex digits.
pub fn parse_request(line: &str) -> Option<Request> {
    if line.encode_utf16().count() > MAX_REQUEST_BYTES {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let token = v.get("token")?.as_str()?;
    let prompt = v.get("prompt")?.as_str()?;
    let hint = match v.get("hint") {
        None => "",
        Some(h) => h.as_str().filter(|h| h.encode_utf16().count() <= 64)?,
    };
    let hex = token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if token.len() != 64 || !hex {
        return None;
    }
    Some(Request { token: token.into(), prompt: prompt.into(), hint: hint.into() })
}

/// What the helper is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Print this secret to ssh.
    Answer(String),
    /// Show the prompt in the terminal and hand back what the user types, visibly or not.
    Relay { echo: bool },
    /// Show the prompt, read nothing, wait to be killed (a FIDO key's "Confirm user presence").
    Notify,
    /// The user cancelled (an asking lease, #21): print nothing and fail, so ssh gives up the
    /// question.
    Cancel,
}

impl Reply {
    /// The one line the helper reads.
    pub fn line(&self) -> String {
        let reply = match self {
            Reply::Answer(secret) => json!({"action": "answer", "secret": secret}),
            Reply::Relay { echo } => json!({"action": "relay", "echo": echo}),
            Reply::Notify => json!({"action": "notify"}),
            Reply::Cancel => json!({"action": "cancel"}),
        };
        reply.to_string()
    }
}

/// The hint that holds for `prompt`. Win32-OpenSSH sets `SSH_ASKPASS_PROMPT=confirm` in its own
/// environment for a confirmation and never clears it, so every later helper sees it as well. A
/// prompt that asks for input is no confirmation, whatever the hint says: one that ends in `:`
/// (ssh's confirmations end in `?`), or a server's text after `(user@host) `.
pub fn hint_for<'a>(prompt: &str, hint: &'a str) -> &'a str {
    let input = prompt.starts_with('(') || prompt.trim_end_matches([' ', '\t']).ends_with(':');
    if hint == "confirm" && input { "" } else { hint }
}

/// The reply to every prompt that is not answered (both helpers carry a copy for when the
/// broker cannot be reached).
pub fn relay_reply(prompt: &str, hint: &str) -> Reply {
    match hint_for(prompt, hint) {
        "none" => Reply::Notify,
        "confirm" => Reply::Relay { echo: true },
        _ => Reply::Relay { echo: relay_echo(prompt) },
    }
}

/// What the broker knows about one token. `used` flips on the first answer and never back.
#[derive(Clone, Debug)]
pub struct Lease {
    pub target: Option<Target>,
    pub used: bool,
}

/// The broker's decision: answer, or relay. An unknown (or dropped) token gets the same relay a
/// used one does, so the reply never tells which it was. Answering is decided without the secret:
/// the caller decrypts only after this said yes. A hinted prompt is never the password question.
pub fn should_answer(lease: Option<&Lease>, prompt: &str, hint: &str) -> bool {
    let Some(lease) = lease.filter(|l| hint.is_empty() && !l.used) else { return false };
    lease.target.as_ref().is_some_and(|t| is_stored_password_prompt(prompt, t))
}

/// A process as [`descends`] sees it: its parent's id, and when it started (on a clock the same
/// for every process).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proc {
    pub parent: u32,
    pub start: u64,
}

/// How many parents [`descends`] climbs at most.
pub const MAX_ANCESTORS: usize = 64;

/// Whether process `peer` is the process a token was made for, `root` (its id and start), or
/// descends from it (#503): a token alone is readable from the environment of everything its
/// process starts. `lookup` tells a process's parent and start; `None` (gone, or not readable)
/// says no. A "parent" that started after its child took a dead parent's id: not the parent.
pub fn descends(peer: u32, root: (u32, u64), mut lookup: impl FnMut(u32) -> Option<Proc>) -> bool {
    let (mut pid, mut child_start) = (peer, u64::MAX);
    for _ in 0..=MAX_ANCESTORS {
        let Some(p) = lookup(pid) else { return false };
        if p.start > child_start {
            return false;
        }
        if pid == root.0 {
            return p.start == root.1;
        }
        (pid, child_start) = (p.parent, p.start);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh_config::parse_ssh_g;

    const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HOST_KEY: &str = concat!(
        "The authenticity of host '[127.0.0.1]:2222 ([127.0.0.1]:2222)' can't be established.\n",
        "ECDSA key fingerprint is SHA256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG.\n",
        "Are you sure you want to continue connecting (yes/no/[fingerprint])? "
    );

    fn posix() -> PathEnv {
        PathEnv { windows: false, home: "/home/alice".into(), program_data: None, username: None }
    }

    fn win() -> PathEnv {
        let home = r"C:\Users\alice".into();
        PathEnv { windows: true, home, program_data: None, username: None }
    }

    fn alice() -> Target {
        Target {
            user: "alice".into(),
            hosts: vec!["db.example.com".into()],
            key_files: vec!["/home/alice/.ssh/id_ed25519".into()],
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_openssh_versions_and_knows_which_honour_askpass_require() {
        let cases = [
            ("OpenSSH_10.3p1, LibreSSL 3.3.6", (10, 3), true),
            ("OpenSSH_for_Windows_9.5p2, LibreSSL 3.4.3", (9, 5), true),
            ("OpenSSH_8.5p1, OpenSSL 1.1.1k  25 Mar 2021", (8, 5), true),
            // 8.4 honours SSH_ASKPASS_REQUIRE but writes a server's keyboard-interactive prompt
            // without `(user@host) `: a jump host could then pose as the target's password
            // question, and a server prompt could switch the echo on. Not used.
            ("OpenSSH_8.4p1 Debian-5, OpenSSL 1.1.1n  15 Mar 2022", (8, 4), false),
            ("OpenSSH_8.1p1, LibreSSL 2.7.3", (8, 1), false),
            ("OpenSSH_for_Windows_8.1p1, LibreSSL 3.0.2", (8, 1), false),
            ("OpenSSH_7.7p1, OpenSSL 1.0.2o", (7, 7), false),
        ];
        for (out, version, ok) in cases {
            assert_eq!(parse_openssh_version(out), Some(version), "{out}");
            assert_eq!(supports_askpass_require(parse_openssh_version(out)), ok, "{out}");
        }
        for out in ["", "garbage", "Dropbear v2022.83", "NotOpenSSH_9.9", "OpenSSH_x.y"] {
            assert_eq!(parse_openssh_version(out), None, "{out}");
            assert!(!supports_askpass_require(parse_openssh_version(out)));
        }
    }

    /// Win32-OpenSSH sets `SSH_ASKPASS_PROMPT` in its own environment for a confirmation and
    /// never clears it: every later helper sees `confirm` too. A prompt that asks for input (it
    /// ends in `:`, or is a server's `(user@host) ` text) is no confirmation, whatever the hint.
    #[test]
    fn a_stale_confirm_hint_neither_shows_nor_withholds_a_password() {
        let lease = Lease { target: Some(alice()), used: false };
        let pw = "alice@db.example.com's password: ";
        assert_eq!(hint_for(pw, "confirm"), "");
        assert!(should_answer(Some(&lease), pw, hint_for(pw, "confirm")));
        assert_eq!(relay_reply(pw, "confirm"), Reply::Relay { echo: false });
        let ki = "(alice@db.example.com) Verification code: ";
        assert_eq!(relay_reply(ki, "confirm"), Reply::Relay { echo: false });
        let planted = "(alice@db.example.com) Allow? ";
        assert_eq!(relay_reply(planted, "confirm"), Reply::Relay { echo: false });
        // A real confirmation keeps its hint, and is shown while typed.
        let add = "Add key /home/alice/.ssh/id_ed25519 (alice@laptop) to agent?";
        assert_eq!(hint_for(add, "confirm"), "confirm");
        assert_eq!(relay_reply(add, "confirm"), Reply::Relay { echo: true });
        assert!(!should_answer(Some(&lease), add, hint_for(add, "confirm")));
        assert_eq!(hint_for(pw, "none"), "none");
        assert_eq!(hint_for(pw, ""), "");
    }

    #[test]
    fn the_target_names_the_host_and_its_alias() {
        let t = target("u", "Box.LAN", None, &[], None, &posix()).unwrap();
        let hosts = strings(&["Box.LAN", "box.lan"]);
        assert_eq!(t, Target { user: "u".into(), hosts, key_files: vec![] });
        let aliased = target("u", "h", Some("alias"), &[], None, &posix()).unwrap();
        assert_eq!(aliased.hosts, ["h", "alias"]);
        // An empty alias is none, as Electron's `if (cfg.hostKeyAlias)` reads it.
        assert_eq!(target("u", "h", Some(""), &[], None, &posix()).unwrap().hosts, ["h"]);
        assert_eq!(target("", "h", None, &[], None, &posix()), None);
        assert_eq!(target("u", "", None, &[], None, &posix()), None);
    }

    #[test]
    fn answers_only_this_targets_own_password_prompt() {
        let t = alice();
        for ok in ["alice@db.example.com's password: ", "(alice@db.example.com) Password: "] {
            assert!(is_stored_password_prompt(ok, &t), "{ok}");
        }
        let kerberos = "(alice@db.example.com) Password for alice@EXAMPLE.COM: ";
        assert!(is_stored_password_prompt(kerberos, &t));
        let refused = [
            "bob@db.example.com's password: ",
            "alice@jump.example.com's password: ",
            "(alice@jump.example.com) Password: ",
            "(alice@db.example.com) Verification code: ",
            "(alice@db.example.com) New password: ",
            "(alice@db.example.com) Retype new password: ",
            "Enter passphrase for key '/home/alice/.ssh/id_rsa': ",
            "Enter passphrase for key '/home/alice/.ssh/id_ed25519':",
            HOST_KEY,
            "alice@db.example.com's password: \nx",
            "(alice@db.example.com) Your token expired.\nPassword: ",
            "alice@db.example.com's password:",
            "xalice@db.example.com's password: ",
            "",
        ];
        for prompt in refused {
            assert!(!is_stored_password_prompt(prompt, &t), "{prompt:?}");
        }
        let own_key = "Enter passphrase for key '/home/alice/.ssh/id_ed25519': ";
        assert!(is_stored_password_prompt(own_key, &t));
    }

    #[test]
    fn a_user_with_a_space_is_read_whole_from_ssh_g() {
        let output = "user John Doe\r\nhostname win.example.com\r\nport 22\r\n";
        let cfg = parse_ssh_g(output, &win()).unwrap();
        let john = target(&cfg.user, &cfg.hostname, None, &cfg.identity_files, None, &win());
        let john = john.unwrap();
        assert_eq!(john.user, "John Doe");
        assert!(is_stored_password_prompt("John Doe@win.example.com's password: ", &john));
        assert!(is_stored_password_prompt("(John Doe@win.example.com) Password: ", &john));
        assert!(!is_stored_password_prompt("Doe@win.example.com's password: ", &john));
    }

    #[test]
    fn a_long_key_path_matches_ssh_s_cut_and_windows_either_separator() {
        let long = format!("/home/alice/{}", "k".repeat(120));
        let files = std::slice::from_ref(&long);
        let t = target("alice", "h", None, files, Some(&long), &posix()).unwrap();
        let cut: String = long.chars().take(100).collect();
        assert!(is_stored_password_prompt(&format!("Enter passphrase for key '{cut}': "), &t));
        // The cut counts UTF-16 units, as Electron's `slice(0, 100)`: an emoji is two of them.
        let astral = format!("/\u{1f511}{}", "k".repeat(120));
        let files = std::slice::from_ref(&astral);
        let t = target("alice", "h", None, files, Some(&astral), &posix()).unwrap();
        let at = |n: usize| format!("Enter passphrase for key '/\u{1f511}{}': ", "k".repeat(n));
        assert!(is_stored_password_prompt(&at(97), &t));
        assert!(!is_stored_password_prompt(&at(98), &t));
        // A cut through the emoji has no cut form: the shorter path is another file.
        let split = format!("/{}\u{1f511}k", "k".repeat(98));
        let files = std::slice::from_ref(&split);
        let t = target("alice", "h", None, files, Some(&split), &posix()).unwrap();
        let shorter = format!("Enter passphrase for key '/{}': ", "k".repeat(98));
        assert!(!is_stored_password_prompt(&shorter, &t));
        let file = r"C:\Users\u\.ssh\id".to_string();
        let files = std::slice::from_ref(&file);
        let t = target("u", "h", None, files, Some(&file), &win()).unwrap();
        assert!(is_stored_password_prompt("Enter passphrase for key 'C:/Users/u/.ssh/id': ", &t));
        assert!(is_stored_password_prompt(r"Enter passphrase for key 'C:\Users\u\.ssh\id': ", &t));
    }

    /// #1140: only the profile's key, never one of ssh's default identities.
    #[test]
    fn only_the_profiles_key_is_answered() {
        let names = ["id_rsa", "id_ecdsa", "id_ecdsa_sk", "id_ed25519", "id_ed25519_sk"];
        let defaults: Vec<String> = names.iter().map(|k| format!("/home/alice/.ssh/{k}")).collect();
        let passphrase = |f: &str| format!("Enter passphrase for key '{f}': ");
        let pw = "alice@db.example.com's password: ";
        let host = "db.example.com";
        let password_only = target("alice", host, None, &defaults, None, &posix()).unwrap();
        assert!(password_only.key_files.is_empty());
        for f in &defaults {
            assert!(!is_stored_password_prompt(&passphrase(f), &password_only));
        }
        let lease = Lease { target: Some(password_only), used: false };
        assert!(!should_answer(Some(&lease), &passphrase(&defaults[3]), ""));
        assert!(should_answer(Some(&lease), pw, ""));
        let mut with_work = defaults.clone();
        with_work.push("/home/alice/keys/work".into());
        let work = Some("/home/alice/keys/work");
        let keyed = target("alice", host, None, &with_work, work, &posix());
        let keyed = keyed.unwrap();
        assert!(is_stored_password_prompt(&passphrase("/home/alice/keys/work"), &keyed));
        assert!(!is_stored_password_prompt(&passphrase(&defaults[0]), &keyed));
        let files = strings(&["/home/alice/.ssh/work"]);
        for raw in ["~/.ssh/work", "%d/.ssh/work"] {
            let t = target("alice", host, None, &files, Some(raw), &posix()).unwrap();
            assert_eq!(t.key_files, files, "{raw}");
        }
        // A profile key that is a default name is the profile's choice; the other defaults are not.
        let chosen =
            target("alice", host, None, &defaults, Some(defaults[3].as_str()), &posix()).unwrap();
        assert!(is_stored_password_prompt(&passphrase(&defaults[3]), &chosen));
        assert!(!is_stored_password_prompt(&passphrase(&defaults[0]), &chosen));
        // ssh lists no identity file: no passphrase is answered.
        let unlisted =
            target("alice", host, None, &[], Some(defaults[3].as_str()), &posix()).unwrap();
        assert!(!is_stored_password_prompt(&passphrase(&defaults[3]), &unlisted));
        let gone = target("alice", host, None, &defaults, Some("/home/alice/keys/gone"), &posix());
        assert!(gone.unwrap().key_files.is_empty());
        let unknown = target("alice", host, None, &files, Some("%C/x"), &posix()).unwrap();
        assert!(unknown.key_files.is_empty());
        let other_case = strings(&["/home/alice/Keys/work"]);
        let posix_case = target("alice", host, None, &other_case, work, &posix());
        assert!(posix_case.unwrap().key_files.is_empty());
    }

    #[test]
    fn windows_ignores_case_and_separator_but_answers_in_ssh_s_spelling() {
        let files = strings(&[r"C:\Users\alice\.ssh\id_rsa", r"C:\Users\Alice\Keys\Work"]);
        let t = target("u", "h", None, &files, Some("c:/users/alice/keys/work"), &win()).unwrap();
        let passphrase = |f: &str| format!("Enter passphrase for key '{f}': ");
        assert!(is_stored_password_prompt(&passphrase(r"C:\Users\Alice\Keys\Work"), &t));
        assert!(is_stored_password_prompt(&passphrase("C:/Users/Alice/Keys/Work"), &t));
        assert!(!is_stored_password_prompt(&passphrase(r"C:\Users\alice\.ssh\id_rsa"), &t));
    }

    #[test]
    fn hints_and_used_or_unknown_leases_are_never_answered() {
        let pw = "alice@db.example.com's password: ";
        let lease = Lease { target: Some(alice()), used: false };
        assert!(should_answer(Some(&lease), pw, ""));
        assert!(!should_answer(Some(&lease), pw, "confirm"));
        assert!(!should_answer(Some(&lease), pw, "none"));
        assert!(!should_answer(Some(&Lease { used: true, ..lease.clone() }), pw, ""));
        assert!(!should_answer(Some(&Lease { target: None, used: false }), pw, ""));
        assert!(!should_answer(None, pw, ""));
        assert_eq!(relay_reply("Confirm user presence for key ED25519-SK", "none"), Reply::Notify);
        let confirm = relay_reply("Allow shared connection to host? ", "confirm");
        assert_eq!(confirm, Reply::Relay { echo: true });
        let otp = relay_reply("(alice@db.example.com) Verification code: ", "");
        assert_eq!(otp, Reply::Relay { echo: false });
    }

    #[test]
    fn only_the_host_key_answer_is_shown_while_typed() {
        assert!(relay_echo(HOST_KEY));
        assert!(relay_echo("Please type 'yes', 'no' or the fingerprint: "));
        for hidden in ["(alice@db.example.com) Verification code: ", "x's password: ", ""] {
            assert!(!relay_echo(hidden), "{hidden}");
        }
        // A server's keyboard-interactive prompt is written by the server: it may say anything,
        // "(yes/no" included, and what is typed there can be a secret. ssh puts `(user@host) `
        // before it; nothing that starts so is shown. (Electron shows it: a deliberate difference.)
        for planted in [
            "(alice@db.example.com) Password (yes/no): ",
            "(alice@db.example.com) Please type 'yes' and then your password: ",
        ] {
            assert!(!relay_echo(planted), "{planted}");
        }
    }

    #[test]
    fn a_question_title_names_the_connection_and_lends_a_server_none_of_ssh_s_titles() {
        let title = |prompt: &str, yes_no| question_title("core-sw", prompt, yes_no);
        assert_eq!(title("Enter passphrase for key '/k/id': ", false), "core-sw: Key passphrase");
        assert_eq!(title("alice@db's password: ", false), "core-sw: Password");
        assert_eq!(title(HOST_KEY, true), "core-sw: Unknown host");
        assert_eq!(title("Allow use of key x?", true), "core-sw: Confirm");
        assert_eq!(title("Verification code: ", false), "core-sw: SSH asks");
        assert_eq!(question_title("", "alice@db's password: ", false), "Password");
        // The server's own text, behind the `(user@host) ` ssh writes: it may say anything.
        for planted in [
            "(alice@db) Enter passphrase for key '/k/id': ",
            "(alice@db) Password: ",
            "(alice@db) The authenticity of host 'x' can't be established. (yes/no)? ",
        ] {
            assert_eq!(title(planted, planted.contains("yes/no")), "core-sw: Server asks");
        }
    }

    #[test]
    fn a_question_body_is_clamped_and_shows_no_control_or_bidi_character() {
        assert_eq!(question_body(HOST_KEY), HOST_KEY.trim());
        let tall = question_body(&format!("(alice@db) {}", "x\n".repeat(100)));
        assert_eq!(tall.lines().count(), QUESTION_LINES);
        assert!(tall.ends_with('\u{2026}'), "{tall}");
        let wide = question_body(&"y".repeat(10_000));
        assert_eq!(wide.chars().count(), QUESTION_CHARS + 1);
        let hidden = question_body("(alice@db) pay\u{202e}fdp\x1b[8m");
        assert_eq!(hidden, "(alice@db) pay\\u{202E}fdp\u{241b}[8m");
    }

    #[test]
    fn requests_are_read_strictly() {
        let line = |v: serde_json::Value| v.to_string();
        let ok = parse_request(&line(json!({"token": TOKEN, "prompt": "p", "hint": "none"})));
        assert_eq!(ok.unwrap().hint, "none");
        let no_hint = parse_request(&line(json!({"token": TOKEN, "prompt": "p"}))).unwrap();
        assert_eq!((no_hint.prompt.as_str(), no_hint.hint.as_str()), ("p", ""));
        let refused = [
            json!({"token": TOKEN, "prompt": "p", "hint": 5}),
            json!({"token": TOKEN, "prompt": "p", "hint": "x".repeat(65)}),
            json!({"token": TOKEN, "prompt": 5}),
            json!({"token": "A".repeat(64), "prompt": "p"}),
            json!({"token": "a".repeat(63), "prompt": "p"}),
            json!({"token": format!("{TOKEN}\n"), "prompt": "p"}),
            json!({"prompt": "p"}),
            json!({"token": TOKEN}),
            json!(["token"]),
            json!(null),
            json!(5),
        ];
        for v in refused {
            assert_eq!(parse_request(&line(v.clone())), None, "{v}");
        }
        assert_eq!(parse_request("{nope"), None);
        let huge = line(json!({"token": TOKEN, "prompt": "x".repeat(MAX_REQUEST_BYTES)}));
        assert_eq!(parse_request(&huge), None);
        // The limit counts UTF-16 units, as Electron's `line.length`: 18000 bytes, 9000 units.
        let wide = line(json!({"token": TOKEN, "prompt": "é".repeat(9000)}));
        assert!(wide.len() > MAX_REQUEST_BYTES && parse_request(&wide).is_some());
    }

    #[test]
    fn replies_are_one_json_line() {
        assert_eq!(Reply::Answer("pw".into()).line(), r#"{"action":"answer","secret":"pw"}"#);
        assert_eq!(Reply::Relay { echo: true }.line(), r#"{"action":"relay","echo":true}"#);
        assert_eq!(Reply::Notify.line(), r#"{"action":"notify"}"#);
    }

    #[test]
    fn a_password_prompt_is_the_unterminated_end_of_output() {
        assert!(matches_password_prompt("lukas@server's password: "));
        assert!(matches_password_prompt("Password:"));
        assert!(matches_password_prompt("Enter passphrase for key '/Users/x/.ssh/id_ed25519': "));
        assert!(matches_password_prompt("Enter your LDAP password: \t"));
        let refused = [
            "password: changed yesterday\n",
            "Last login: Thu Jul  3 09:00\nlukas@server ~ $ ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "Enter your LDAP password:\n",
            "Enter your LDAP password:\r\n",
        ];
        for tail in refused {
            assert!(!matches_password_prompt(tail), "{tail:?}");
        }
    }

    /// pid -> (parent, start): 1 is the app, 10 the pane's ssh (root, started at 100), 11 the
    /// helper it runs, 20 another pane's shell and 21 an agent in it.
    fn table(pid: u32) -> Option<Proc> {
        let (parent, start) = match pid {
            1 => (0, 1),
            10 => (1, 100),
            11 => (10, 150),
            12 => (11, 150),
            20 => (1, 50),
            21 => (20, 200),
            // 30 took the id of a parent that died: it started after its "child" 31.
            30 => (1, 400),
            31 => (30, 300),
            _ => return None,
        };
        Some(Proc { parent, start })
    }

    #[test]
    fn only_the_process_a_token_was_made_for_and_what_it_started_pass() {
        let root = (10, 100);
        for peer in [10, 11, 12] {
            assert!(descends(peer, root, table), "{peer}");
        }
        // Another pane's agent, the app itself, an unknown process.
        for peer in [21, 20, 1, 99] {
            assert!(!descends(peer, root, table), "{peer}");
        }
        // The root's id now names another process (it started later than the one bound).
        assert!(!descends(11, (10, 90), table));
        // A reused parent id ends the chain, even when that id is the root's.
        assert!(!descends(31, (30, 400), table));
    }

    #[test]
    fn the_walk_is_bounded_and_a_loop_ends_it() {
        let looped = |pid: u32| Some(Proc { parent: pid, start: 5 });
        let mut steps = 0;
        let counted = |pid: u32| {
            steps += 1;
            looped(pid)
        };
        assert!(!descends(7, (8, 5), counted));
        assert_eq!(steps, MAX_ANCESTORS + 1);
        // A chain just within the bound still passes.
        let deep = |pid: u32| Some(Proc { parent: pid - 1, start: 5 });
        let peer = 1000 + MAX_ANCESTORS as u32;
        assert!(descends(peer, (1000, 5), deep));
        assert!(!descends(peer + 1, (1000, 5), deep));
    }
}
