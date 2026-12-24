//! Discord Rich Presence: Manifold shows up in the user's Discord as a running app, with its logo,
//! the time since the start and "3 Tabs · 7 Panes · 2 agents working". Ported from Electron's
//! `src/shared/discord-presence.ts`, `src/shared/discord-rpc-frame.ts` and
//! `src/main/discord-presence.ts` (1d9af70f).
//!
//! It talks only to the LOCAL Discord client, over the `discord-ipc-N` named pipe (Windows) or
//! Unix socket a running Discord listens on: no network, no account. Without a running Discord
//! every connect fails and nothing happens, quietly. [`service`] owns the connection, [`frame`]
//! the bytes on it.
//!
//! This file decides WHAT is shown, WHERE Discord listens and WHICH application it is shown as. A
//! Discord status is visible to everyone on the user's friend list and every server they share,
//! so only counts leave by default: never a folder, path, command, pane name or tab title. Two
//! opt-ins, each its own switch: the workspace name (`settings.discordShowWorkspace`) and the
//! tokens used with Claude Code in the last 30 days (`settings.discordShowTokens`).
//! [`build_activity`] is the one place that decides whether either goes out.

pub mod frame;
pub mod service;
pub mod tokens;

use manifold_config::repair::{Config, Platform};
pub use manifold_core::token_format::format_tokens;
use serde_json::{Value, json};

/// The public Application ID of the "Manifold" application in the Discord Developer Portal. Not a
/// secret: every client that shows the presence sends it in the clear. The Portal application
/// supplies the title ("Manifold") and the art asset [`build_activity`] names.
pub const CLIENT_ID: &str = "1548454995534544937";

/// The id this build connects with; empty means "open no socket at all". The two variables count
/// only in an unpackaged build: a shipped binary always shows itself as Manifold.
/// `MANIFOLD_DISCORD_OFF=1` keeps a test run off the developer's real Discord status.
pub fn resolve_client_id(packaged: bool, env: impl Fn(&str) -> Option<String>) -> String {
    if packaged {
        return CLIENT_ID.into();
    }
    if env("MANIFOLD_DISCORD_OFF").as_deref() == Some("1") {
        return String::new();
    }
    match env("MANIFOLD_DISCORD_CLIENT_ID") {
        Some(id) if is_snowflake(&id) => id,
        _ => CLIENT_ID.into(),
    }
}

/// A Discord snowflake, `^\d{17,20}$`: what an Application ID looks like.
fn is_snowflake(s: &str) -> bool {
    (17..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn setting<'a>(config: &'a Config, key: &str) -> Option<&'a Value> {
    config.get("settings").and_then(|s| s.get(key))
}

/// `settings.discordPresence`: absent means ON, only an explicit `false` turns it off.
pub fn presence_enabled(config: &Config) -> bool {
    setting(config, "discordPresence") != Some(&Value::Bool(false))
}

/// `settings.discordShowWorkspace`: absent means OFF, only an explicit `true` shows the name.
pub fn show_workspace(config: &Config) -> bool {
    setting(config, "discordShowWorkspace") == Some(&Value::Bool(true))
}

/// `settings.discordShowTokens`: absent means OFF, only an explicit `true` shows the token total.
pub fn show_tokens(config: &Config) -> bool {
    setting(config, "discordShowTokens") == Some(&Value::Bool(true))
}

/// The user's two opt-ins, each gating its own part of the `state` line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Show {
    pub workspace: bool,
    pub tokens: bool,
}

/// What the app shows. `workspace` is the active tab's workspace NAME, never a plain tab's title:
/// that is usually a folder name, and a folder is exactly what must never reach a Discord status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub tabs: usize,
    pub panes: usize,
    /// Panes whose agent is working.
    pub working: usize,
    pub workspace: Option<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn presence_text(v: &View) -> String {
    let base = format!("{} · {}", plural(v.tabs, "Tab", "Tabs"), plural(v.panes, "Pane", "Panes"));
    if v.working > 0 {
        format!("{base} · {} working", plural(v.working, "agent", "agents"))
    } else {
        base
    }
}

/// Longest workspace name that is ever sent.
pub const MAX_WORKSPACE_CHARS: usize = 64;
/// Discord's lower bound for `state`; a shorter one is refused. Its upper bound, 128, is never
/// reached: the name is cut to 64 and the token text is at most 30, and the counts are at most 92
/// characters with every one at `usize::MAX`.
const FIELD_MIN: usize = 2;
/// Nothing longer than this is even looked at.
const RAW_NAME_CAP: usize = 512;

/// Control characters and the invisible ones that reorder or hide text (Electron's
/// `stripControlChars`).
fn strippable(c: char) -> bool {
    let c = u32::from(c);
    matches!(c, 0..=0x1f | 0x7f..=0x9f | 0x61c | 0x200b | 0x200e | 0x200f | 0x202a..=0x202e)
        || matches!(c, 0x2060 | 0x2066..=0x2069 | 0xfeff)
}

/// A workspace name fit to send: no control characters, trimmed, at most 64 characters (a longer
/// one ends in "…"). Counted in chars, so an emoji is never cut in half.
fn clean_workspace_name(raw: &str) -> Option<String> {
    let whole: String = raw.chars().take(RAW_NAME_CAP).filter(|&c| !strippable(c)).collect();
    let s = whole.trim();
    let s = if s.chars().count() <= MAX_WORKSPACE_CHARS {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(MAX_WORKSPACE_CHARS - 1).collect::<String>())
    };
    (!s.is_empty()).then_some(s)
}

/// The 30-day total as the status line writes it, Electron's Usage page's number. `None` for
/// anything not worth showing: unknown (not read yet, or the read failed), zero, or no count at
/// all. Never "0 tokens".
pub fn tokens_text(total: Option<f64>) -> Option<String> {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let total = total.filter(|t| t.fract() == 0.0 && *t > 0.0 && *t <= SAFE)?;
    Some(format!("{} tokens in 30 days", format_tokens(total)))
}

/// The SET_ACTIVITY payload. `started_at` is ms since the epoch; Discord shows the time since.
/// `tokens` is the 30-day total the service holds, or `None` while it knows none. The workspace
/// name goes out only with `show.workspace` and the token total only with `show.tokens`, whatever
/// the view carries and the service holds; with neither there is no `state` key at all.
pub fn build_activity(v: &View, show: Show, started_at: u64, tokens: Option<f64>) -> Value {
    let mut activity = json!({
        "details": presence_text(v),
        "timestamps": {"start": started_at},
        "assets": {"large_image": "manifold", "large_text": "Manifold"},
    });
    let name = v.workspace.as_deref().filter(|_| show.workspace).and_then(clean_workspace_name);
    let used = tokens_text(tokens.filter(|_| show.tokens));
    let state = [name, used].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if state.chars().count() >= FIELD_MIN {
        activity["state"] = Value::String(state);
    }
    activity
}

/// Where to look for Discord: [`ipc_paths`], or, in an unpackaged build only, the one path in
/// `MANIFOLD_DISCORD_IPC`: a check run's own fake Discord, so the user's real status stays out of
/// it (the same trust rule as `MANIFOLD_DISCORD_CLIENT_ID`).
pub fn discord_paths(
    packaged: bool,
    platform: Platform,
    env: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    match env("MANIFOLD_DISCORD_IPC").filter(|path| !packaged && !path.is_empty()) {
        Some(path) => vec![path],
        None => ipc_paths(platform, env),
    }
}

/// How many `discord-ipc-N` names a client probes. Discord's own SDKs stop at 9.
const IPC_SLOTS: usize = 10;
/// Sandboxed Linux builds of Discord nest the socket below the runtime dir: Flatpak two
/// directories down, Snap one.
const LINUX_SANDBOX_DIRS: [&str; 2] = ["app/com.discordapp.Discord", "snap.discord"];

/// Where a running Discord listens, in the order to try: the first that accepts wins. Windows uses
/// named pipes; macOS and Linux a Unix socket in the first non-empty of XDG_RUNTIME_DIR, TMPDIR,
/// TMP, TEMP, else /tmp. On Linux the Flatpak and Snap sockets follow, but ONLY under
/// XDG_RUNTIME_DIR: that is where those builds put theirs, and it is the one candidate directory
/// private to the user (the owner check in [`service`] looks at the socket, not at the
/// directories above it).
pub fn ipc_paths(platform: Platform, env: impl Fn(&str) -> Option<String>) -> Vec<String> {
    if platform == Platform::Windows {
        return (0..IPC_SLOTS).map(|i| format!(r"\\?\pipe\discord-ipc-{i}")).collect();
    }
    let set = |key| env(key).filter(|v: &String| !v.is_empty());
    let dir = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].into_iter().find_map(set);
    let dir = dir.unwrap_or_else(|| "/tmp".into());
    let dir = dir.trim_end_matches('/');
    let mut paths: Vec<_> = (0..IPC_SLOTS).map(|i| format!("{dir}/discord-ipc-{i}")).collect();
    let runtime = env("XDG_RUNTIME_DIR").unwrap_or_default();
    let runtime = runtime.trim_end_matches('/');
    if platform == Platform::Linux && !runtime.is_empty() {
        for sub in LINUX_SANDBOX_DIRS {
            paths.extend((0..IPC_SLOTS).map(|i| format!("{runtime}/{sub}/discord-ipc-{i}")));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const START: u64 = 1_700_000_000_000;
    const WORKSPACE: Show = Show { workspace: true, tokens: false };
    const BOTH: Show = Show { workspace: true, tokens: true };
    const ID: &str = "123456789012345678";

    fn view(tabs: usize, panes: usize, working: usize, workspace: Option<&str>) -> View {
        View { tabs, panes, working, workspace: workspace.map(Into::into) }
    }

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let vars: HashMap<String, String> =
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |key| vars.get(key).cloned()
    }

    fn linux(vars: &[(&str, &str)]) -> Vec<String> {
        ipc_paths(Platform::Linux, env(vars))
    }

    fn state(v: &View) -> Option<Value> {
        build_activity(v, WORKSPACE, START, None).get("state").cloned()
    }

    fn config(settings: Value) -> Config {
        json!({ "settings": settings }).as_object().unwrap().clone()
    }

    #[test]
    fn presence_text_counts_in_singular_and_plural() {
        assert_eq!(presence_text(&view(3, 7, 0, None)), "3 Tabs · 7 Panes");
        assert_eq!(presence_text(&view(1, 1, 0, None)), "1 Tab · 1 Pane");
        assert_eq!(presence_text(&view(0, 0, 0, None)), "0 Tabs · 0 Panes");
        assert_eq!(presence_text(&view(3, 7, 2, None)), "3 Tabs · 7 Panes · 2 agents working");
        assert_eq!(presence_text(&view(3, 7, 1, None)), "3 Tabs · 7 Panes · 1 agent working");
    }

    #[test]
    fn the_details_line_stays_inside_discords_128_characters() {
        let v = view(usize::MAX, usize::MAX, usize::MAX, None);
        assert!(presence_text(&v).chars().count() <= 128);
    }

    #[test]
    fn an_activity_carries_counts_start_and_art_and_no_state_by_default() {
        let expected = json!({
            "details": "3 Tabs · 7 Panes",
            "timestamps": {"start": START},
            "assets": {"large_image": "manifold", "large_text": "Manifold"},
        });
        assert_eq!(build_activity(&view(3, 7, 0, None), Show::default(), START, None), expected);
    }

    #[test]
    fn the_workspace_name_is_the_state_line_only_with_the_option() {
        let v = view(3, 7, 0, Some("Kundenprojekt"));
        assert_eq!(state(&v), Some("Kundenprojekt".into()));
        let off = build_activity(&v, Show::default(), START, Some(5000.0));
        assert!(off.get("state").is_none());
        assert!(!off.to_string().contains("Kundenprojekt"));
        assert_eq!(state(&view(3, 7, 0, None)), None);
    }

    #[test]
    fn only_an_unpackaged_build_can_be_pointed_at_another_discord() {
        let fake = env(&[("MANIFOLD_DISCORD_IPC", r"\\.\pipe\fake")]);
        assert_eq!(discord_paths(false, Platform::Windows, &fake), [r"\\.\pipe\fake"]);
        let real = ipc_paths(Platform::Windows, env(&[]));
        assert_eq!(discord_paths(true, Platform::Windows, &fake), real);
        assert_eq!(
            discord_paths(false, Platform::Windows, env(&[("MANIFOLD_DISCORD_IPC", "")])),
            real
        );
    }

    #[test]
    fn only_a_real_count_is_worth_a_token_line() {
        assert_eq!(tokens_text(Some(1250.0)).as_deref(), Some("1.3K tokens in 30 days"));
        for none in [None, Some(0.0), Some(-5.0), Some(1.5), Some(9_007_199_254_740_992.0)] {
            assert_eq!(tokens_text(none), None, "{none:?}");
        }
    }

    #[test]
    fn each_opt_in_gates_its_own_part_of_the_state_line() {
        let v = view(3, 7, 0, Some("Backend"));
        let state = |show: Show, tokens: Option<f64>| {
            build_activity(&v, show, START, tokens).get("state").cloned()
        };
        assert_eq!(state(BOTH, Some(4_200_000.0)), Some("Backend · 4.2M tokens in 30 days".into()));
        let tokens_only = Show { workspace: false, tokens: true };
        assert_eq!(state(tokens_only, Some(4_200_000.0)), Some("4.2M tokens in 30 days".into()));
        assert_eq!(state(WORKSPACE, Some(4_200_000.0)), Some("Backend".into()));
        assert_eq!(state(BOTH, None), Some("Backend".into()));
        assert_eq!(state(Show::default(), Some(4_200_000.0)), None);
        // A long name with the token text still fits Discord's 128.
        let long = view(1, 1, 0, Some(&"x".repeat(500)));
        let s = build_activity(&long, BOTH, START, Some(9_007_199_254_740_991.0));
        assert!(s["state"].as_str().unwrap().chars().count() <= 128);
        assert!(show_tokens(&config(json!({"discordShowTokens": true}))));
        assert!(!show_tokens(&config(json!({}))));
        assert!(!show_tokens(&config(json!({"discordShowTokens": "yes"}))));
    }

    #[test]
    fn a_one_character_name_is_left_out() {
        // Discord refuses a field shorter than two.
        assert_eq!(state(&view(1, 1, 0, Some("A"))), None);
        assert_eq!(state(&view(1, 1, 0, Some("AB"))), Some("AB".into()));
    }

    #[test]
    fn a_name_loses_control_characters_and_surrounding_space() {
        assert_eq!(state(&view(1, 1, 0, Some(" a\u{1b}[31mb\r\n "))), Some("a[31mb".into()));
        assert_eq!(clean_workspace_name(" \u{7} "), None);
        assert_eq!(clean_workspace_name("a\u{202e}b\u{feff}\u{200b}"), Some("ab".into()));
    }

    #[test]
    fn a_long_name_is_cut_to_64_characters_with_an_ellipsis() {
        let out = clean_workspace_name(&"x".repeat(200)).unwrap();
        assert_eq!(out.chars().count(), MAX_WORKSPACE_CHARS);
        assert!(out.ends_with('…'));
        let exact = "y".repeat(MAX_WORKSPACE_CHARS);
        assert_eq!(clean_workspace_name(&exact), Some(exact));
    }

    #[test]
    fn an_emoji_is_never_cut_in_half() {
        let out = clean_workspace_name(&"\u{1F600}".repeat(100)).unwrap();
        assert_eq!(out.chars().count(), MAX_WORKSPACE_CHARS);
        assert!(out.starts_with('\u{1F600}'));
        // The raw cap of 512 lands among emoji, behind characters that are stripped afterwards.
        let padded = format!("{}{}", "\u{0}".repeat(500), "\u{1F600}".repeat(32));
        assert_eq!(clean_workspace_name(&padded), Some("\u{1F600}".repeat(12)));
    }

    #[test]
    fn windows_tries_the_ten_named_pipes_in_order() {
        let p = ipc_paths(Platform::Windows, env(&[]));
        assert_eq!(p.len(), 10);
        assert_eq!(p[0], r"\\?\pipe\discord-ipc-0");
        assert_eq!(p[9], r"\\?\pipe\discord-ipc-9");
    }

    #[test]
    fn unix_takes_the_first_set_directory_without_its_trailing_slash() {
        let both = [("XDG_RUNTIME_DIR", "/run/user/1000/"), ("TMPDIR", "/x")];
        assert_eq!(linux(&both)[0], "/run/user/1000/discord-ipc-0");
        let mac = ipc_paths(Platform::Mac, env(&[("TMPDIR", "/var/folders/ab/T/")]));
        assert_eq!(mac[3], "/var/folders/ab/T/discord-ipc-3");
        assert_eq!(linux(&[("TMP", "/t1"), ("TEMP", "/t2")])[0], "/t1/discord-ipc-0");
        assert_eq!(linux(&[("TEMP", "/t2")])[0], "/t2/discord-ipc-0");
        assert_eq!(linux(&[])[9], "/tmp/discord-ipc-9");
        // An EMPTY variable is not a directory: it would name a root-level socket.
        assert_eq!(linux(&[("XDG_RUNTIME_DIR", ""), ("TMPDIR", "/t")])[0], "/t/discord-ipc-0");
    }

    #[test]
    fn linux_tries_flatpak_and_snap_after_the_plain_sockets() {
        let p = linux(&[("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(p.len(), 30);
        assert_eq!(p[9], "/run/user/1000/discord-ipc-9");
        assert_eq!(p[10], "/run/user/1000/app/com.discordapp.Discord/discord-ipc-0");
        assert_eq!(p[20], "/run/user/1000/snap.discord/discord-ipc-0");
        assert_eq!(ipc_paths(Platform::Mac, env(&[("TMPDIR", "/t")])).len(), 10);
    }

    #[test]
    fn the_sandbox_names_are_never_probed_under_a_shared_temp_dir() {
        let shared: [&[(&str, &str)]; 3] =
            [&[], &[("TMPDIR", "/tmp")], &[("XDG_RUNTIME_DIR", ""), ("TEMP", "/t")]];
        for vars in shared {
            let p = linux(vars);
            assert_eq!(p.len(), 10);
            assert!(!p.iter().any(|x| x.contains("com.discordapp") || x.contains("snap.discord")));
        }
    }

    #[test]
    fn the_shipped_id_is_a_snowflake() {
        assert!(is_snowflake(CLIENT_ID) && is_snowflake(ID));
        assert!(!is_snowflake("abc") && !is_snowflake("1234567890123456") && !is_snowflake(""));
    }

    #[test]
    fn a_packaged_build_ignores_every_variable() {
        assert_eq!(resolve_client_id(true, env(&[("MANIFOLD_DISCORD_CLIENT_ID", ID)])), CLIENT_ID);
        assert_eq!(resolve_client_id(true, env(&[("MANIFOLD_DISCORD_OFF", "1")])), CLIENT_ID);
    }

    #[test]
    fn an_unpackaged_build_takes_a_well_formed_id_and_the_off_switch() {
        let id = |v| resolve_client_id(false, env(&[("MANIFOLD_DISCORD_CLIENT_ID", v)]));
        assert_eq!(id(ID), ID);
        assert_eq!(id("abc"), CLIENT_ID);
        assert_eq!(resolve_client_id(false, env(&[])), CLIENT_ID);
        let off = |v| resolve_client_id(false, env(&[("MANIFOLD_DISCORD_OFF", v)]));
        assert_eq!(off("1"), "");
        assert_eq!(off("0"), CLIENT_ID);
        let both = env(&[("MANIFOLD_DISCORD_OFF", "1"), ("MANIFOLD_DISCORD_CLIENT_ID", ID)]);
        assert_eq!(resolve_client_id(false, both), "");
    }

    #[test]
    fn presence_is_on_unless_switched_off_and_the_name_off_unless_switched_on() {
        assert!(presence_enabled(&Config::new()));
        assert!(presence_enabled(&config(json!({}))));
        assert!(presence_enabled(&config(json!({"discordPresence": true}))));
        assert!(!presence_enabled(&config(json!({"discordPresence": false}))));
        assert!(!show_workspace(&config(json!({}))));
        assert!(!show_workspace(&config(json!({"discordShowWorkspace": false}))));
        assert!(!show_workspace(&config(json!({"discordShowWorkspace": "yes"}))));
        assert!(show_workspace(&config(json!({"discordShowWorkspace": true}))));
    }
}
