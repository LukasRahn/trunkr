//! The remote tmux sessions of SSH keep-alive profiles. Every keep-alive pane starts a session of
//! ours on its host ([`ssh::keep_alive_command`]) and nothing ends one, so Settings lists them
//! under the profile and ends the one the user picks. Here: the argv of the two one-off ssh calls,
//! what their output means, and which sessions a pane of this app still uses. Never an automatic
//! kill: a session that is only disconnected looks exactly like an orphaned one from outside.

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::js::{js_space, js_truthy};
use crate::names::{OLD_TMUX_PREFIX, TMUX_PREFIX};
use crate::ssh::{self, PROGRAM_FOLDERS, is_valid_session_id};
use crate::ssh_guard::{last_visible_line, strip_terminal_noise};

/// One-off calls have no terminal: BatchMode makes ssh fail instead of asking (a profile that logs
/// in by password only cannot be listed, and says so), ConnectTimeout bounds a dead host. They come
/// first, so a profile's own option cannot turn them off (ssh keeps the first value). No pty and
/// none of the user's `ssh_config` forwards, which a connected pane holds already (with
/// `ExitOnForwardFailure` the list would fail while it runs), and never a ControlMaster of its own:
/// a persisting one would outlive the call (a pane's master is used).
const EXEC_ARGS: [&str; 9] = [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "ControlMaster=no",
];

/// The environment of a one-off ssh (`None`: removed): no askpass at all, neither for this ssh nor
/// for a jump host's, which does not inherit BatchMode (#851). The caller also gives it no
/// terminal to ask on (no console window on Windows, a session of its own elsewhere).
pub const EXEC_ENV: [(&str, Option<&str>); 4] = [
    ("DISPLAY", None),
    ("WAYLAND_DISPLAY", None),
    ("SSH_ASKPASS", None),
    ("SSH_ASKPASS_REQUIRE", Some("never")),
];

/// What the list command prints on a host without tmux, told apart from "no sessions" without
/// reading a shell's "not found" text. The colon is outside the session names' charset, so no
/// tmux session can pose as it.
const NO_TMUX_MARKER: &str = "trunkr:no-tmux";

/// What a refused unknown host key turns into: a pane's connect is where that key is accepted.
pub const HOST_KEY_HINT: &str =
    "Host key verification failed. Open this profile in a pane once to accept the host key.";

/// What a refused changed host key turns into: no pane accepts that one (#706). An agent reads it
/// too, so it names no way around the warning: someone may be posing as the server.
pub const HOST_KEY_CHANGED: &str = "The server's host key changed since this device last logged \
    in, so ssh refuses it. Only the user decides whether the old key leaves known_hosts.";

/// Why ssh refused the host's key, when its last line says it did: unknown here, or changed (ssh
/// says so above that line).
pub fn host_key_refusal(stderr: &str) -> Option<&'static str> {
    if last_visible_line(stderr).as_deref() != Some("Host key verification failed.") {
        return None;
    }
    let changed = stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED");
    Some(if changed { HOST_KEY_CHANGED } else { HOST_KEY_HINT })
}

/// Whether a profile's panes run in tmux (`keepAlive`, any truthy value), so it can leave sessions
/// behind.
pub fn keep_alive(p: &Value) -> bool {
    p.get("keepAlive").is_some_and(js_truthy)
}

/// The ssh argv (without the program) for one remote command, or why the profile breaks the field
/// rule ([`ssh::field_error`], the one guard of every sink that spawns ssh).
fn exec_args(
    p: &Value,
    remote: &str,
    key_exists: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    if let Some(problem) = ssh::field_error(p) {
        return Err(problem);
    }
    let mut args: Vec<String> = EXEC_ARGS.iter().map(|a| a.to_string()).collect();
    args.extend(ssh::build_args(p, key_exists, &[]));
    args.push(remote.to_owned());
    Ok(args)
}

/// The argv that lists the host's tmux sessions, of which [`parse_list`] takes ours. The remote
/// command is one word holding no single quote (like [`ssh::keep_alive_command`]); the format sits
/// in double quotes, since `#` starts a comment in a POSIX shell. It always exits 0 on the host
/// ("no server running" is no error), so a failed ssh always means the connection failed, never
/// the query.
pub fn list_args(p: &Value, key_exists: &dyn Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let remote = format!(
        "sh -c 'PATH=$PATH:{PROGRAM_FOLDERS}; \
         command -v tmux >/dev/null 2>&1 || {{ echo {NO_TMUX_MARKER}; exit 0; }}; \
         tmux ls -F \"#{{session_name}} #{{session_created}} #{{session_attached}}\" \
         2>/dev/null; exit 0'"
    );
    exec_args(p, &remote, key_exists)
}

/// A session of ours on a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSession {
    /// The name without its prefix, checked again on the way in.
    pub id: String,
    /// Started under the app's former name ([`OLD_TMUX_PREFIX`]).
    pub former: bool,
    /// When tmux made it, in Unix seconds.
    pub created: u64,
    /// A client is attached to it right now (some pane, somewhere).
    pub attached: bool,
}

impl RemoteSession {
    /// Its name on the host.
    pub fn name(&self) -> String {
        session_name(&self.id, self.former)
    }
}

/// What tmux calls session `id`.
fn session_name(id: &str, former: bool) -> String {
    format!("{}{id}", if former { OLD_TMUX_PREFIX } else { TMUX_PREFIX })
}

/// What the session of a pane with the id `id` can be called on its server: today's name, then the
/// former one. Empty for an id Trunkr never made.
pub fn kept_names(id: &str) -> Vec<String> {
    let names = [false, true].map(|former| session_name(id, former));
    names.into_iter().filter(|_| is_valid_session_id(id)).collect()
}

/// The list command's output: whether the host has no tmux, and our sessions on it (none: tmux
/// is there and runs no server). The host's output is untrusted: a line that is not exactly
/// `<prefix><id> <created> <attached>` (another program's session, an escape sequence in front,
/// an id outside the generated charset) is dropped, never shown or put into a command.
pub fn parse_list(output: &str) -> (bool, Vec<RemoteSession>) {
    let digits =
        |s: &str, max: usize| (1..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let mut no_tmux = false;
    let mut sessions = Vec::new();
    for line in output.lines().map(|l| l.trim_matches(js_space)) {
        if line == NO_TMUX_MARKER {
            no_tmux = true;
            continue;
        }
        let ours = line.strip_prefix(TMUX_PREFIX).map(|rest| (rest, false));
        let former = || line.strip_prefix(OLD_TMUX_PREFIX).map(|rest| (rest, true));
        let Some((rest, former)) = ours.or_else(former) else { continue };
        let fields: Vec<&str> = rest.split(' ').collect();
        let [id, created, attached] = fields[..] else { continue };
        if !is_valid_session_id(id) || !digits(created, 12) || !digits(attached, 6) {
            continue;
        }
        sessions.push(RemoteSession {
            id: id.to_owned(),
            former,
            created: created.parse().unwrap_or_default(),
            attached: attached.parse::<u32>().is_ok_and(|n| n > 0),
        });
    }
    (no_tmux, sessions)
}

/// The argv that ends session `id`, one from under the app's former name (`former`) or not, and
/// the only way to one: the id is checked against the generated charset again (it came from the
/// host), and a session a pane still uses is refused here too, not only by a button that is not
/// drawn (whichever name it has: which of the two that pane is in, only the host knows). The host
/// swallows tmux's own failure (gone already is the goal); the list read afterwards is what counts.
pub fn kill_args(
    p: &Value,
    id: &str,
    former: bool,
    live: &HashSet<String>,
    key_exists: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    if !is_valid_session_id(id) {
        return Err("No terminal Trunkr keeps".into());
    }
    if live.contains(id) {
        return Err("A pane still uses this terminal".into());
    }
    let name = session_name(id, former);
    let remote = format!(
        "sh -c 'PATH=$PATH:{PROGRAM_FOLDERS}; tmux kill-session -t {name} 2>/dev/null; exit 0'"
    );
    exec_args(p, &remote, key_exists)
}

/// Every session id a pane of this app still uses: the leaves of each saved workspace and of the
/// last layout, and `running`, the ids of the panes running now. Those count on their own: a
/// torn-off pane is in no tab's tree, and the layout is saved after a change, not with it.
pub fn live_session_ids(
    config: &Map<String, Value>,
    running: impl IntoIterator<Item = String>,
) -> HashSet<String> {
    fn walk(node: &Value, ids: &mut HashSet<String>) {
        if node.get("type").and_then(Value::as_str) == Some("leaf") {
            if let Some(id) = node.get("sshSession").and_then(Value::as_str) {
                ids.insert(id.to_owned());
            }
            return;
        }
        // The repair checks these trees as objects only: what a hand-edited one hides here is
        // skipped, which only under-reports, and ending a session still asks first.
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, ids);
        }
    }
    fn array(v: Option<&Value>) -> &[Value] {
        v.and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
    let mut ids: HashSet<String> = running.into_iter().collect();
    let workspaces = array(config.get("workspaces"));
    let tabs = array(config.get("lastLayout").and_then(|l| l.get("tabs")));
    for tree in workspaces.iter().chain(tabs).filter_map(|w| w.get("tree")) {
        walk(tree, &mut ids);
    }
    ids
}

/// Why a one-off ssh failed, in one line: the last line it printed (a refused host key says why,
/// [`host_key_refusal`]), else that it timed out or failed.
pub fn error_text(stderr: &str, timed_out: bool) -> String {
    if let Some(why) = host_key_refusal(stderr) {
        return why.into();
    }
    let last = last_visible_line(stderr);
    let refused = last.as_deref().is_some_and(|line| line.contains("Permission denied ("));
    if let Some(why) = key_not_used(stderr).filter(|_| refused) {
        return format!("Key file not used: {why}");
    }
    match last {
        Some(line) => line,
        None if timed_out => "ssh timed out".into(),
        None => "ssh failed".into(),
    }
}

/// What ssh says when it does not use a key file (`Load key "<path>": bad permissions`), that
/// a refused login names (#938). Only these words: a server's banner reaches stderr too, so the
/// line never carries a reason ssh's own list does not have.
const KEY_REASONS: [&str; 2] = ["bad permissions", "invalid format"];

/// Why ssh did not use a key file, from its last such line (a banner comes before ssh's own).
fn key_not_used(stderr: &str) -> Option<&'static str> {
    let visible = strip_terminal_noise(stderr);
    visible.split(['\r', '\n']).rev().find_map(|line| {
        let rest = line.trim_matches(js_space).strip_prefix("Load key \"")?;
        let why = rest.rsplit_once("\": ")?.1.trim_matches(js_space);
        KEY_REASONS.into_iter().find(|reason| *reason == why)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn profile() -> Value {
        json!({"id": "p1", "name": "box", "host": "example.com", "user": "me", "port": 2222,
            "identityFile": "~/.ssh/k", "keepAlive": true,
            "extraOptions": ["ConnectTimeout=60"]})
    }

    /// #938: a key file ssh did not use is the reason only for a refused login, in ssh's own
    /// words. A login that went on with another key and then failed keeps its own line, and a
    /// server's banner shaped like ssh's line puts nothing of its own into it.
    #[test]
    fn a_key_file_ssh_did_not_use_is_the_reason_only_for_a_refused_login() {
        let skipped = "Load key \"C:\\k\": bad permissions\r\n";
        let refused = format!("{skipped}me@box: Permission denied (publickey).\r\n");
        assert_eq!(error_text(&refused, false), "Key file not used: bad permissions");
        let closed = format!("{skipped}Connection closed by 10.0.0.1 port 22\r\n");
        assert_eq!(error_text(&closed, false), "Connection closed by 10.0.0.1 port 22");
        let banner = "Load key \"x\": run chmod 777 ~/.ssh and retry\r\n";
        let spoofed = format!("{banner}me@box: Permission denied (publickey).\r\n");
        assert_eq!(error_text(&spoofed, false), "me@box: Permission denied (publickey).");
        let both = format!("{banner}{skipped}me@box: Permission denied (publickey).\r\n");
        assert_eq!(error_text(&both, false), "Key file not used: bad permissions");
    }

    #[test]
    fn list_args_put_batch_mode_first_and_the_command_last_as_one_word() {
        let args = list_args(&profile(), &|_| true).unwrap();
        assert_eq!(args[..EXEC_ARGS.len()], EXEC_ARGS);
        // The profile's own options come after ours: ssh keeps the first value.
        let at = |s: &str| args.iter().position(|a| a == s).unwrap();
        assert!(at("ConnectTimeout=10") < at("ConnectTimeout=60"));
        assert!(args.contains(&"IdentitiesOnly=yes".to_string()));
        let n = args.len();
        assert_eq!(args[n - 2], "me@example.com");
        assert_eq!(
            args[n - 1],
            concat!(
                "sh -c 'PATH=$PATH:$HOME/.local/bin:/usr/local/bin:/opt/homebrew/bin:",
                "/home/linuxbrew/.linuxbrew/bin:/usr/bin:/bin; ",
                "command -v tmux >/dev/null 2>&1 || { echo trunkr:no-tmux; exit 0; }; ",
                "tmux ls -F \"#{session_name} #{session_created} #{session_attached}\" ",
                "2>/dev/null; exit 0'"
            )
        );
        // No single quote inside the outer pair.
        assert_eq!(args[n - 1].matches('\'').count(), 2);
    }

    #[test]
    fn any_truthy_keep_alive_counts() {
        assert!(keep_alive(&profile()));
        assert!(keep_alive(&json!({"keepAlive": 1})));
        assert!(!keep_alive(&json!({"keepAlive": 0})));
        assert!(!keep_alive(&json!({"keepAlive": ""})));
        assert!(!keep_alive(&json!({"host": "h"})));
    }

    #[test]
    fn a_profile_that_breaks_the_field_rule_gets_no_argv() {
        let bad = json!({"id": "p1", "host": "-oProxyCommand=x", "keepAlive": true});
        assert!(list_args(&bad, &|_| false).is_err());
        let live = HashSet::new();
        assert!(kill_args(&bad, "abcd1234", false, &live, &|_| false).is_err());
    }

    #[test]
    fn parse_keeps_only_our_well_formed_lines() {
        let out = concat!(
            "<ours>abcd1234 1700000000 0\r\n",
            "  <ours>zz99 1700000001 2  \n",
            "<former>abcd1234 1690000000 0\n",
            "<former>ABCD1234 1 0\n",
            "other 1700000000 1\n",
            "<ours>ABCD1234 1 0\n",
            "<ours>abc 1 0\n",
            "<ours>abcd1234;rm 1 0\n",
            "<ours>abcd1234 1 0 extra\n",
            "<ours>abcd1234 1234567890123 0\n",
            "\u{1b}[31m<ours>abcd1234 1 0\n",
            "trunkr:no-tmux-x\n",
            "\n"
        )
        .replace("<ours>", TMUX_PREFIX)
        .replace("<former>", OLD_TMUX_PREFIX);
        let (no_tmux, sessions) = parse_list(&out);
        assert!(!no_tmux);
        let session = |id: &str, former, created, attached| RemoteSession {
            id: id.into(),
            former,
            created,
            attached,
        };
        assert_eq!(
            sessions,
            [
                session("abcd1234", false, 1_700_000_000, false),
                session("zz99", false, 1_700_000_001, true),
                session("abcd1234", true, 1_690_000_000, false),
            ]
        );
        assert_eq!(sessions[0].name(), format!("{TMUX_PREFIX}abcd1234"));
        assert_eq!(sessions[2].name(), format!("{OLD_TMUX_PREFIX}abcd1234"));
        assert_eq!(parse_list("trunkr:no-tmux\n"), (true, vec![]));
        assert_eq!(parse_list(""), (false, vec![]));
    }

    #[test]
    fn kill_refuses_a_bad_id_and_a_live_session() {
        let live: HashSet<String> = ["inuse123".to_string()].into();
        let p = profile();
        assert_eq!(
            kill_args(&p, "x'; rm -rf ~", false, &live, &|_| false).unwrap_err(),
            "No terminal Trunkr keeps"
        );
        for (former, prefix) in [(false, TMUX_PREFIX), (true, OLD_TMUX_PREFIX)] {
            assert_eq!(
                kill_args(&p, "inuse123", former, &live, &|_| false).unwrap_err(),
                "A pane still uses this terminal"
            );
            let args = kill_args(&p, "gone1234", former, &live, &|_| false).unwrap();
            assert_eq!(args[..EXEC_ARGS.len()], EXEC_ARGS);
            assert_eq!(
                args.last().unwrap(),
                &format!(
                    "sh -c 'PATH=$PATH:{PROGRAM_FOLDERS}; \
                     tmux kill-session -t {prefix}gone1234 2>/dev/null; exit 0'"
                )
            );
        }
    }

    #[test]
    fn live_ids_come_from_saved_trees_the_last_layout_and_running_panes() {
        let leaf = |id: &str, s: &str| json!({"type": "leaf", "id": id, "sshSession": s});
        let config = json!({
            "workspaces": [
                {"name": "a", "tree": {"type": "split", "children": [leaf("pane-1", "ws111111"),
                    {"type": "split", "children": [leaf("pane-2", "ws222222")]}]}},
                {"name": "no tree"},
                {"name": "odd", "tree": {"type": "split", "children": null}},
                {"name": "odd2", "tree": "x"}
            ],
            "lastLayout": {"tabs": [{"tree": leaf("pane-3", "tab33333")},
                {"tree": {"type": "leaf", "id": "pane-4"}}]}
        });
        let ids = live_session_ids(config.as_object().unwrap(), ["run44444".to_string()]);
        let want: HashSet<String> =
            ["ws111111", "ws222222", "tab33333", "run44444"].map(String::from).into();
        assert_eq!(ids, want);
        let empty = live_session_ids(&Map::new(), Vec::new());
        assert!(empty.is_empty());
        let null_layout = json!({"lastLayout": null});
        assert!(live_session_ids(null_layout.as_object().unwrap(), Vec::new()).is_empty());
    }

    #[test]
    fn error_text_names_the_last_line_or_what_happened() {
        let hk = "Warning: x\r\nHost key verification failed.\r\n";
        assert_eq!(error_text(hk, false), HOST_KEY_HINT);
        let changed = "@@@\r\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n\
            Host key for box has changed and you have requested strict checking.\r\n\
            Host key verification failed.\r\n";
        assert_eq!(error_text(changed, false), HOST_KEY_CHANGED);
        assert_eq!(
            error_text("me@h: Permission denied (publickey).\n", false),
            "me@h: Permission denied (publickey)."
        );
        assert_eq!(error_text(" \n", true), "ssh timed out");
        assert_eq!(error_text("", false), "ssh failed");
    }
}
