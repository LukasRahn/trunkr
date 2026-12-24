//! Opening a host: `ssh … -s <destination> sftp`, built from the pane's own rules
//! (`manifold_core::ssh`), and started with its pipes as the session's.
//!
//! What OpenSSH's `sftp` passes ssh goes FIRST ([`SFTP_OPTIONS`]): ssh keeps the first value it
//! gets, and a profile's own `RequestTTY=yes` would otherwise give the session a terminal, which
//! garbles the binary protocol. No port forwards (`ClearAllForwardings`), no agent forwarding, no
//! local or remote command: a file browser needs none of them.

use std::path::Path;
use std::process::Stdio;

use manifold_core::ssh::{
    CONNECT_TIMEOUT, KEEPALIVE_ARGS, SshRef, build_args, shell_host, spawn_refusal, unsafe_fields,
};
use serde_json::Value;

use crate::session::{Error, ErrorKind, Result, Session};

/// OpenSSH's `sftp` options for its ssh, and no terminal.
pub const SFTP_OPTIONS: [&str; 13] = [
    "-T",
    "-o",
    "ForwardX11=no",
    "-o",
    "ForwardAgent=no",
    "-o",
    "PermitLocalCommand=no",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "RemoteCommand=none",
    "-o",
    "RequestTTY=no",
];

/// Why an ad-hoc destination opens no SFTP: its prompts would be the app's dialogs, and the point
/// of one is that the app never asks for, nor keeps, that password.
pub const ADHOC_REFUSAL: &str = "SFTP needs a saved SSH profile or a host from your SSH config";

/// How one host is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SftpSpawn {
    /// ssh's arguments, the subsystem request last.
    pub args: Vec<String>,
    /// What the column and the transfers call the host.
    pub label: String,
    /// The profile's stored password (encrypted), to answer its prompt once.
    pub password_enc: Option<String>,
    /// The profile's own key: the one key whose passphrase the stored password may answer.
    pub identity_file: Option<String>,
}

fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The ssh call for `reference`, or why there is none.
pub fn sftp_spawn(
    reference: &SshRef,
    profiles: &[Value],
    key_exists: &dyn Fn(&str) -> bool,
) -> std::result::Result<SftpSpawn, String> {
    let mut args: Vec<String> = SFTP_OPTIONS.iter().map(|a| a.to_string()).collect();
    match reference {
        SshRef::Adhoc(_) => Err(ADHOC_REFUSAL.into()),
        SshRef::ConfigHost { host } => {
            if host.starts_with('-') || host.trim().is_empty() || shell_host(host) {
                return Err(spawn_refusal(reference, profiles));
            }
            args.extend(KEEPALIVE_ARGS.iter().map(|a| a.to_string()));
            args.extend(CONNECT_TIMEOUT.iter().map(|a| a.to_string()));
            args.extend(["-s".to_string(), host.clone(), "sftp".to_string()]);
            Ok(SftpSpawn { args, label: host.clone(), password_enc: None, identity_file: None })
        }
        SshRef::Profile { id } => {
            let p = profiles
                .iter()
                .find(|p| text(p, "id") == Some(id.as_str()))
                .filter(|p| !unsafe_fields(p))
                .ok_or_else(|| spawn_refusal(reference, profiles))?;
            let mut defaults: Vec<&str> = KEEPALIVE_ARGS.to_vec();
            defaults.extend(CONNECT_TIMEOUT);
            defaults.push("-s");
            args.extend(build_args(p, key_exists, &defaults));
            args.push("sftp".into());
            let label = text(p, "name").or_else(|| text(p, "host")).unwrap_or("ssh").to_string();
            Ok(SftpSpawn {
                args,
                label,
                password_enc: text(p, "passwordEnc").map(str::to_string),
                identity_file: text(p, "identityFile").map(str::to_string),
            })
        }
    }
}

/// Starts `program` (ssh, or a test's `sftp-server`) with `args` and `env` (`None`: removed) and
/// speaks SFTP with it. On Windows it gets no console window of its own.
pub fn start(program: &Path, args: &[String], env: &[(String, Option<String>)]) -> Result<Session> {
    start_until(program, args, env, None, |_| ())
}

/// [`start`], ended (ssh killed) once `stop` turns true before the server spoke. `spawned` gets
/// its process id once it started (its askpass lease is bound to it).
pub fn start_until(
    program: &Path,
    args: &[String],
    env: &[(String, Option<String>)],
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    spawned: impl FnOnce(u32),
) -> Result<Session> {
    // No tether: once logged in it ends with its stdin, the app's end of the pipe, a crash
    // included; before that it holds no login.
    let mut cmd = manifold_core::ssh::hidden_command(program, args, env);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|e| {
        Error::new(ErrorKind::Failed, format!("Could not start {}: {e}", program.display()))
    })?;
    spawned(child.id());
    Session::start_until(child, stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::ssh::parse_destination;
    use serde_json::json;

    #[test]
    fn a_profile_opens_with_sftps_options_first_and_its_own_after() {
        let profiles = vec![json!({"id": "p1", "name": "web", "host": "w.example", "user": "ops",
            "port": 2222, "identityFile": "~/.ssh/k", "passwordEnc": "v10x",
            "extraOptions": ["ServerAliveInterval=10"], "forwards": ["-D 1080"]})];
        let spawn = sftp_spawn(&SshRef::Profile { id: "p1".into() }, &profiles, &|_| true).unwrap();
        let args = spawn.args.join(" ");
        // The first value wins in ssh: sftp's options, then the profile's, then the defaults.
        let at = |s: &str| args.find(s).unwrap_or_else(|| panic!("{s} in {args}"));
        assert!(at("RequestTTY=no") < at("ServerAliveInterval=10"), "{args}");
        assert!(at("ServerAliveInterval=10") < at("ServerAliveInterval=30"), "{args}");
        // `-s` is a flag: the destination's last argument is the subsystem.
        assert!(args.ends_with(" ops@w.example sftp") && at(" -s ") < at("ops@w"), "{args}");
        assert!(args.contains("-p 2222") && args.contains("-i ~/.ssh/k"), "{args}");
        assert!(!args.contains("1080"), "a pane's forward reached SFTP: {args}");
        assert_eq!(spawn.label, "web");
        assert_eq!(spawn.password_enc.as_deref(), Some("v10x"));
        assert_eq!(spawn.identity_file.as_deref(), Some("~/.ssh/k"));
    }

    #[test]
    fn a_config_host_opens_and_an_adhoc_one_or_a_bad_profile_does_not() {
        let host = SshRef::ConfigHost { host: "core".into() };
        let spawn = sftp_spawn(&host, &[], &|_| false).unwrap();
        assert!(spawn.args.join(" ").ends_with("-s core sftp"));
        assert!(
            sftp_spawn(&SshRef::ConfigHost { host: "-oProxyCommand=x".into() }, &[], &|_| false)
                .is_err()
        );
        for host in ["h$(id)", "\"x -oProxyCommand=probe-marker.exe y\"", "h x"] {
            let shell = SshRef::ConfigHost { host: host.into() };
            assert!(sftp_spawn(&shell, &[], &|_| false).is_err(), "{host:?}");
        }
        let adhoc = SshRef::Adhoc(parse_destination("me@h").unwrap());
        assert_eq!(sftp_spawn(&adhoc, &[], &|_| false).unwrap_err(), ADHOC_REFUSAL);
        assert!(sftp_spawn(&SshRef::Profile { id: "gone".into() }, &[], &|_| false).is_err());
        let bad = vec![json!({"id": "b", "host": "h\nx"})];
        assert!(sftp_spawn(&SshRef::Profile { id: "b".into() }, &bad, &|_| false).is_err());
    }
}
