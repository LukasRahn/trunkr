//! The hook in Claude Code's `settings.json`, shared with the Electron app: the same file, the same
//! command, the same marker (`src/shared/hook-registry.ts`, `src/main/hook-installer.ts` and
//! `src/main/claude-settings-file.ts` at 1d9af70f). The file also belongs to Claude Code and other
//! tools, so only what is ours is touched, a file that cannot be understood is never written,
//! and nothing is written when nothing changed.

use manifold_config::atomic::write_atomic;
use manifold_config::format::{parse, to_pretty};
use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::uninstall::subfolders;

/// Every command of ours contains it: it is the folder the hook is installed in.
pub const MARKER: &str = "manifold-pulse";

/// The hook: Electron's `pulse/hook.cjs` at 1d9af70f (git blob 9f230cb) plus the spawn-error fix
/// of #273, the loops of #291, the queued prompt's Thinking of #379, the agent's folder of #398,
/// #418's StopFailure, quiet notifications and the subagents a Stop lists, and the subagents of
/// #457 and #458 (their calls repeat the main agent's line, which lists them) and the limit resets
/// in the usage cache (#679), which the frozen Electron never got. Both apps
/// install it at the same place and speak the same protocol through it, so where both still run,
/// each start puts its own copy back; under Electron's copy a loop entry runs once, as a plain
/// prompt, and the header shows every subagent's call again.
pub const HOOK_JS: &str = include_str!("../hook.cjs");

/// Claude Code's event, the argument `hook.cjs` gets, and the matcher Claude Code requires on the
/// tool events. Electron does not know StopFailure and drops it, so while both apps run, each
/// start rewrites settings.json once.
const EVENTS: [(&str, &str, Option<&str>); 11] = [
    ("PreToolUse", "pre", Some("*")),
    ("PostToolUse", "post", Some("*")),
    ("UserPromptSubmit", "prompt", None),
    ("Stop", "stop", None),
    ("Notification", "notify", None),
    ("SessionStart", "start", None),
    ("SessionEnd", "end", None),
    ("PreCompact", "compact", None),
    ("SubagentStart", "subagent-start", None),
    ("SubagentStop", "subagent-stop", None),
    ("StopFailure", "stop-failure", None),
];

type Settings = Map<String, Value>;

/// The settings.json as it was before our first edit, beside it ([`write_settings`]).
pub const SETTINGS_BACKUP: &str = "settings.json.manifold.bak";

/// Where Claude Code runs the hook from: `<claude dir>/manifold-pulse/hook.cjs`, spelled as Node's
/// `path.join` spells it, since that string is the command Electron registers: a
/// `CLAUDE_CONFIG_DIR` of `C:/x/.claude` written as is would differ, and the two apps would then
/// rewrite the shared file at every start, each putting its own spelling back.
pub fn hook_path(claude_dir: &Path) -> PathBuf {
    let dir = node_normalize(&claude_dir.to_string_lossy(), cfg!(windows));
    PathBuf::from(dir).join(MARKER).join("hook.cjs")
}

/// `p` as Node's `path.normalize` writes it: one kind of separator (`\` on Windows), no empty or
/// `.` segments, `..` resolved and never above the root, no trailing separator.
// shortcut: a UNC root (`\\server\share`) keeps its `\\`, but a `..` can climb into it; Node stops
// there. Only a Claude folder on a network share with `..` in its path would differ.
fn node_normalize(p: &str, win: bool) -> String {
    let sep = if win { "\\" } else { "/" };
    let is_sep = |c: char| c == '/' || (win && c == '\\');
    let b = p.as_bytes();
    let drive = win && b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let (mut prefix, rest) = if drive { (p[..2].to_string(), &p[2..]) } else { (String::new(), p) };
    let absolute = rest.starts_with(is_sep);
    let unc = win && !drive && absolute && rest[1..].starts_with(is_sep);
    if unc {
        prefix.push_str("\\\\");
    } else if absolute {
        prefix.push_str(sep);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split(is_sep) {
        match seg {
            "" | "." => {}
            ".." if parts.last().is_some_and(|l| *l != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(seg),
        }
    }
    let body = parts.join(sep);
    if body.is_empty() && prefix.is_empty() { ".".into() } else { format!("{prefix}{body}") }
}

/// A group is ours when one of its commands contains the marker. Total over junk a foreign tool
/// left in the shared file: a junk entry is simply not ours.
fn is_ours(group: &Value) -> bool {
    let Some(hooks) = group.get("hooks").and_then(Value::as_array) else { return false };
    hooks.iter().any(|h| h.get("command").and_then(Value::as_str).is_some_and(is_marked))
}

fn is_marked(command: &str) -> bool {
    command.contains(MARKER)
}

/// An event's group list; `null` counts as empty.
fn groups(v: &Value) -> &[Value] {
    v.as_array().map_or(&[][..], Vec::as_slice)
}

/// A group list the transforms can walk: `null`, or a list of objects.
fn walkable(list: &Value) -> bool {
    list.is_null() || list.as_array().is_some_and(|l| l.iter().all(Value::is_object))
}

/// The groups that are not ours, or `None` when dropping ours emptied the event. A list that was
/// empty already stays (#157): it is a foreign key, not ours to delete.
fn without_ours(all: &[Value]) -> Option<Value> {
    let kept: Vec<Value> = all.iter().filter(|g| !is_ours(g)).cloned().collect();
    (!kept.is_empty() || all.is_empty()).then_some(Value::Array(kept))
}

fn group(hook: &str, arg: &str, matcher: Option<&str>) -> Value {
    let command = format!("node \"{hook}\" {arg}");
    let mut g = json!({"hooks": [{"type": "command", "command": command}]});
    if let Some(m) = matcher {
        g["matcher"] = json!(m);
    }
    g
}

/// `settings` with our groups registered for every event. Idempotent, and in place (#286): a
/// group of ours is replaced where it sat, so a second registration is byte-identical and no
/// write follows; stale copies of ours anywhere are dropped, foreign groups keep their places.
pub fn add(settings: &Settings, hook: &str) -> Settings {
    let mut hooks = Map::new();
    let existing = settings.get("hooks").and_then(Value::as_object);
    for (event, list) in existing.into_iter().flatten() {
        let all = groups(list);
        match EVENTS.iter().find(|(e, _, _)| *e == event.as_str()) {
            Some(&(_, arg, matcher)) => {
                let mut next = Vec::new();
                let mut inserted = false;
                for g in all {
                    if !is_ours(g) {
                        next.push(g.clone());
                    } else if !inserted {
                        next.push(group(hook, arg, matcher));
                        inserted = true;
                    }
                }
                if !inserted {
                    next.push(group(hook, arg, matcher));
                }
                hooks.insert(event.clone(), Value::Array(next));
            }
            None => {
                if let Some(kept) = without_ours(all) {
                    hooks.insert(event.clone(), kept);
                }
            }
        }
    }
    for (event, arg, matcher) in EVENTS {
        if !hooks.contains_key(event) {
            hooks.insert(event.into(), Value::Array(vec![group(hook, arg, matcher)]));
        }
    }
    let mut next = settings.clone();
    next.insert("hooks".into(), Value::Object(hooks));
    next
}

/// `settings` without our groups; foreign groups and other keys stay.
pub fn remove(settings: &Settings) -> Settings {
    let mut next = settings.clone();
    let Some(existing) = settings.get("hooks").and_then(Value::as_object) else { return next };
    let hooks: Settings = existing
        .iter()
        .filter_map(|(event, list)| without_ours(groups(list)).map(|kept| (event.clone(), kept)))
        .collect();
    next.insert("hooks".into(), Value::Object(hooks));
    next
}

/// A JSON file that must hold an object: empty when it is missing, an error when it does not parse
/// or holds anything else.
pub(crate) fn read_object(path: &Path) -> io::Result<Map<String, Value>> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{path:?}: {what}"));
    if !path.exists() {
        // A link to nothing (its drive not mounted) is no missing file: a write would replace it.
        return match fs::symlink_metadata(path) {
            Ok(_) => Err(bad("a link to nothing")),
            Err(_) => Ok(Map::new()),
        };
    }
    let text = fs::read(path)?;
    // A UTF-8 byte order mark, as Windows PowerShell 5.1 writes one: Claude Code reads the file.
    let text = String::from_utf8_lossy(&text);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match parse(text).map_err(|e| bad(&e.to_string()))? {
        Value::Object(map) => Ok(map),
        _ => Err(bad("not a JSON object")),
    }
}

/// `dir`'s settings.json; empty when there is none. An error for a file that does not parse or
/// whose `hooks` the transforms cannot walk: a file that is not understood is never rewritten.
/// `hooks: null` reads as absent.
pub fn read_settings(dir: &Path) -> io::Result<Settings> {
    let path = dir.join("settings.json");
    let mut settings = read_object(&path)?;
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{path:?}: {what}"));
    match settings.get("hooks") {
        None | Some(Value::Null) => {}
        Some(Value::Object(hooks)) => {
            for (event, list) in hooks {
                if !walkable(list) {
                    return Err(bad(&format!("hooks.{event} is not a list of hook groups")));
                }
            }
        }
        Some(_) => return Err(bad("hooks is not an object")),
    }
    if settings.get("hooks").is_some_and(Value::is_null) {
        settings.shift_remove("hooks");
    }
    Ok(settings)
}

/// Writes `dir`'s settings.json as `JSON.stringify(settings, null, 2)`, atomically. The first
/// edit keeps the file as it was in `settings.json.manifold.bak`, once, never a rolling copy.
pub fn write_settings(dir: &Path, settings: &Settings) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("settings.json");
    let bak = dir.join(SETTINGS_BACKUP);
    if path.exists() && !bak.exists() {
        fs::copy(&path, &bak)?;
    }
    // A link (into a dotfiles repo) stays a link: the file it points at is written.
    let path = fs::canonicalize(&path).unwrap_or(path);
    write_atomic(&path, to_pretty(settings).as_bytes())
}

/// Applies `change` to `dir`'s settings.json and writes the result unless it is the same: Electron
/// does the same comparison, so neither app rewrites the shared file at every start.
pub(crate) fn update(dir: &Path, change: impl FnOnce(&Settings) -> Settings) -> io::Result<()> {
    let current = read_settings(dir)?;
    let next = change(&current);
    if to_pretty(&next) != to_pretty(&current) {
        write_settings(dir, &next)?;
    }
    Ok(())
}

/// Registers the hook at `hook` in `dir`'s settings.json.
pub fn install_into(dir: &Path, hook: &Path) -> io::Result<()> {
    command_safe(hook)?;
    update(dir, |s| add(s, &hook.to_string_lossy()))
}

/// Refuses a hook path the command (`node "<hook>" <event>`, which a shell runs at every event)
/// would not name as it is (#510): a `"`, `$`, backtick or `%` in it changes the command, and a
/// relative one names a file wherever Claude Code happens to run.
fn command_safe(hook: &Path) -> io::Result<()> {
    if hook.is_relative() || hook.to_string_lossy().contains(['"', '$', '`', '%']) {
        let why = format!("{hook:?}: no path for the hook command");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    Ok(())
}

/// Takes our groups out of `dir`'s settings.json; a missing file stays missing.
pub fn unregister(dir: &Path) -> io::Result<()> {
    update(dir, remove)
}

/// Puts the bundled hook at `hook`, unless it is there byte for byte. Atomic, so Claude Code never
/// runs half a file. Nothing where no command could run it.
fn place_hook(hook: &Path) -> io::Result<()> {
    command_safe(hook)?;
    if fs::read(hook).is_ok_and(|b| b == HOOK_JS.as_bytes()) {
        return Ok(());
    }
    if let Some(dir) = hook.parent() {
        fs::create_dir_all(dir)?;
    }
    write_atomic(hook, HOOK_JS.as_bytes())
}

/// Pulse switched on: the hook in place and registered in `claude_dir` and in every login
/// profile of `profiles`. An error of the main registration is returned (the switch goes back
/// off); a profile that cannot be written is skipped.
pub fn enable(claude_dir: &Path, profiles: &[PathBuf]) -> io::Result<()> {
    let hook = hook_path(claude_dir);
    place_hook(&hook)?;
    install_into(claude_dir, &hook)?;
    for dir in profiles {
        let _ = install_into(dir, &hook);
    }
    Ok(())
}

/// Pulse switched off: our groups out of every settings.json, and the hook copy deleted. This
/// also stops Pulse in Electron's panes until Electron's next start re-registers it: the
/// registration is one and the same. Besides `profiles`, every folder in `profiles_root`
/// (`claude-profiles`, shared with Electron) is unregistered, as the uninstall does: a removed
/// account keeps its folder, and a pane may still run in it (#419). A profile that cannot be
/// written keeps the hook copy: it may still name it, and Claude Code would fail on every event
/// there without it.
pub fn disable(claude_dir: &Path, profiles: &[PathBuf], profiles_root: &Path) -> io::Result<()> {
    unregister(claude_dir)?;
    let mut all_out = true;
    let on_disk = subfolders(profiles_root);
    for dir in profiles.iter().chain(&on_disk) {
        all_out &= unregister(dir).is_ok();
    }
    if all_out {
        let _ = fs::remove_file(hook_path(claude_dir));
    }
    Ok(())
}

/// The start-up self-heal of an enabled Pulse (Electron's gotcha #10): the hook copy can lag an
/// update, and the registration can vanish (the file is shared; `enabled` can arrive by sync from
/// a device where it was never installed). Best effort: nothing here may stop the start. `Err`
/// only for a Claude folder no hook command could name (#510), for the log.
pub fn refresh(claude_dir: &Path, profiles: &[PathBuf]) -> io::Result<()> {
    let hook = hook_path(claude_dir);
    command_safe(&hook)?;
    let _ = place_hook(&hook);
    let _ = install_into(claude_dir, &hook);
    for dir in profiles {
        let _ = install_into(dir, &hook);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HOOK_JS, Settings, add, disable, enable, groups, hook_path, install_into, is_ours,
        node_normalize, read_settings, refresh, remove, write_settings,
    };
    use serde_json::{Map, Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};

    const HOOK: &str = "/x/manifold-pulse/hook.cjs";

    /// Whether any group of ours is registered.
    fn has(settings: &Settings) -> bool {
        let existing = settings.get("hooks").and_then(Value::as_object);
        existing.into_iter().flatten().any(|(_, list)| groups(list).iter().any(is_ours))
    }

    fn obj(v: Value) -> Map<String, Value> {
        let Value::Object(m) = v else { panic!("not an object") };
        m
    }

    fn group(command: String) -> Value {
        json!({"hooks": [{"type": "command", "command": command}]})
    }

    fn ours(arg: &str) -> Value {
        group(format!("node \"{HOOK}\" {arg}"))
    }

    fn foreign(name: &str) -> Value {
        group(format!("node \"/other/{name}.cjs\" run"))
    }

    fn stale(arg: &str) -> Value {
        group(format!("node \"/old/manifold-pulse/hook.cjs\" {arg}"))
    }

    fn hooks_of(settings: &Map<String, Value>) -> Value {
        settings["hooks"].clone()
    }

    #[test]
    fn remove_strips_only_ours_and_the_events_it_emptied() {
        let s = obj(json!({"hooks": {"SessionStart": [ours("start"), foreign("a")]}}));
        assert_eq!(hooks_of(&remove(&s)), json!({"SessionStart": [foreign("a")]}));
        let s = obj(json!({"hooks": {"SessionStart": [ours("start")]}}));
        assert_eq!(hooks_of(&remove(&s)), json!({}));
    }

    /// #157: an event whose list was empty already is a foreign key, not ours to delete.
    #[test]
    fn remove_keeps_a_foreign_event_that_was_empty_already() {
        let s = obj(json!({"hooks": {"PreToolUse": [], "SessionStart": [ours("start")]}}));
        assert_eq!(hooks_of(&remove(&s)), json!({"PreToolUse": []}));
        let s = obj(json!({"hooks": {"Custom": null}}));
        assert_eq!(hooks_of(&remove(&s)), json!({"Custom": []}));
    }

    #[test]
    fn add_is_idempotent_next_to_an_empty_foreign_key() {
        let once = add(&obj(json!({"hooks": {"Custom": []}})), HOOK);
        assert_eq!(add(&once, HOOK), once);
        assert_eq!(once["hooks"]["Custom"], json!([]));
    }

    /// #286: a group of ours is replaced where it sat, so re-registering changes nothing.
    #[test]
    fn add_replaces_ours_in_place() {
        let first = obj(json!({"hooks": {"SessionStart": [ours("start"), foreign("a")]}}));
        let want = json!([ours("start"), foreign("a")]);
        assert_eq!(add(&first, HOOK)["hooks"]["SessionStart"], want);
        let list = json!([foreign("a"), ours("start"), foreign("b")]);
        let middle = obj(json!({"hooks": {"SessionStart": list}}));
        assert_eq!(add(&middle, HOOK)["hooks"]["SessionStart"], list);
    }

    #[test]
    fn add_collapses_stale_copies_of_ours_at_the_first_ones_place() {
        let list = json!([stale("start"), foreign("a"), stale("start")]);
        let s = obj(json!({"hooks": {"SessionStart": list}}));
        let want = json!([ours("start"), foreign("a")]);
        assert_eq!(add(&s, HOOK)["hooks"]["SessionStart"], want);
    }

    #[test]
    fn add_strips_ours_from_an_event_it_no_longer_registers() {
        let s = obj(json!({"hooks": {"Custom": [stale("old"), foreign("a")]}}));
        let next = add(&s, HOOK);
        assert_eq!(next["hooks"]["Custom"], json!([foreign("a")]));
        assert_eq!(next["hooks"]["SessionStart"], json!([ours("start")]));
    }

    #[test]
    fn add_registers_every_event_with_a_matcher_only_on_tool_events() {
        let next = add(&Map::new(), HOOK);
        let events = [
            ("PreToolUse", "pre"),
            ("PostToolUse", "post"),
            ("UserPromptSubmit", "prompt"),
            ("Stop", "stop"),
            ("Notification", "notify"),
            ("SessionStart", "start"),
            ("SessionEnd", "end"),
            ("PreCompact", "compact"),
            ("SubagentStart", "subagent-start"),
            ("SubagentStop", "subagent-stop"),
            ("StopFailure", "stop-failure"),
        ];
        for (event, arg) in events {
            let group = &next["hooks"][event][0];
            assert_eq!(group["hooks"][0]["command"], format!("node \"{HOOK}\" {arg}"));
            let tool = event.ends_with("ToolUse");
            assert_eq!(group.get("matcher").is_some(), tool, "{event}");
        }
        assert_eq!(next["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert!(has(&next));
        assert!(!has(&remove(&next)));
        assert_eq!(hooks_of(&remove(&next)), json!({}));
    }

    #[test]
    fn add_keeps_foreign_hooks_and_other_settings() {
        let other = json!({"matcher": "*", "hooks": [{"type": "command", "command": "node o.js"}]});
        let s = obj(json!({"model": "opus", "hooks": {"PreToolUse": [other]}}));
        let next = add(&s, HOOK);
        assert_eq!(next["model"], "opus");
        let pre = next["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0], other);
        assert_eq!(pre[1]["hooks"][0]["command"], format!("node \"{HOOK}\" pre"));
    }

    /// The text Electron's `JSON.stringify(settings, null, 2)` writes, key order included, so
    /// neither app takes the other's registration for a change.
    #[test]
    fn writes_what_electron_writes() {
        let text = manifold_config::format::to_pretty(&add(&obj(json!({"model": "opus"})), HOOK));
        let head = [
            "{",
            "  \"model\": \"opus\",",
            "  \"hooks\": {",
            "    \"PreToolUse\": [",
            "      {",
            "        \"hooks\": [",
            "          {",
            "            \"type\": \"command\",",
            "            \"command\": \"node \\\"/x/manifold-pulse/hook.cjs\\\" pre\"",
            "          }",
            "        ],",
            "        \"matcher\": \"*\"",
            "      }",
            "    ],",
            "    \"PostToolUse\": [",
        ]
        .join("\n");
        assert!(text.starts_with(&head), "{text}");
    }

    #[test]
    fn has_finds_ours_only() {
        assert!(has(&obj(json!({"hooks": {"SessionStart": [ours("start")]}}))));
        assert!(!has(&obj(json!({"hooks": {"SessionStart": [foreign("a")]}}))));
        assert!(!has(&Map::new()));
    }

    /// #295: junk inside a foreign group is stepped over, never a reason to fail.
    #[test]
    fn junk_inside_a_group_is_simply_not_ours() {
        let junk = json!({"hooks": [null, "nope", 42, {"command": null}, {"type": "command"}]});
        let s = obj(json!({"hooks": {"SessionStart": [junk]}}));
        assert!(!has(&s));
        assert_eq!(hooks_of(&remove(&s)), json!({"SessionStart": [junk]}));
        let next = add(&s, HOOK);
        assert!(has(&next));
        assert_eq!(next["hooks"]["SessionStart"][0], junk);
        let command = format!("node \"{HOOK}\" start");
        let mixed = json!({"hooks": [null, {"type": "command", "command": command}]});
        assert!(has(&obj(json!({"hooks": {"SessionStart": [mixed]}}))));
    }

    fn settings_file(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    #[test]
    fn reads_nothing_as_empty_and_refuses_what_it_cannot_walk() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_settings(dir.path()).unwrap().is_empty());
        let refused = [
            r#"{nope"#,
            r#"null"#,
            r#"[1]"#,
            r#""x""#,
            r#"{"hooks": "oops"}"#,
            r#"{"hooks": []}"#,
            r#"{"hooks": {"Stop": {}}}"#,
            r#"{"hooks": {"Stop": [null]}}"#,
            r#"{"hooks": {"Stop": [[]]}}"#,
        ];
        for text in refused {
            fs::write(settings_file(dir.path()), text).unwrap();
            assert!(read_settings(dir.path()).is_err(), "{text}");
        }
        fs::write(settings_file(dir.path()), r#"{"hooks": {"Stop": null}}"#).unwrap();
        assert!(read_settings(dir.path()).is_ok());
        fs::write(settings_file(dir.path()), r#"{"hooks": null, "model": "x"}"#).unwrap();
        assert_eq!(read_settings(dir.path()).unwrap(), obj(json!({"model": "x"})));
    }

    #[test]
    fn enable_places_the_hook_and_registers_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join(".claude");
        enable(&claude, &[]).unwrap();
        let hook = hook_path(&claude);
        assert_eq!(fs::read_to_string(&hook).unwrap(), HOOK_JS);
        let settings = read_settings(&claude).unwrap();
        assert!(has(&settings));
        let command = format!("node \"{}\" stop", hook.display());
        assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"], command);
        // There was no file before, so there is nothing to keep.
        assert!(!claude.join("settings.json.manifold.bak").exists());

        // Registered already: neither a refresh nor a second enable writes, so a compact file
        // stays compact.
        let compact = serde_json::to_string(&settings).unwrap();
        fs::write(settings_file(&claude), &compact).unwrap();
        refresh(&claude, &[]).unwrap();
        enable(&claude, &[]).unwrap();
        assert_eq!(fs::read_to_string(settings_file(&claude)).unwrap(), compact);
    }

    #[test]
    fn the_first_edit_keeps_the_original_once() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path();
        let original = "{\n    \"model\": \"opus\"\n}";
        fs::write(settings_file(claude), original).unwrap();
        enable(claude, &[]).unwrap();
        disable(claude, &[], &claude.join("claude-profiles")).unwrap();
        let bak = claude.join("settings.json.manifold.bak");
        assert_eq!(fs::read_to_string(bak).unwrap(), original);
        let after = read_settings(claude).unwrap();
        assert_eq!(after["model"], "opus");
        assert!(!has(&after));
        assert!(!hook_path(claude).exists());
    }

    #[test]
    fn write_settings_writes_json_stringify_text() {
        let dir = tempfile::tempdir().unwrap();
        write_settings(dir.path(), &obj(json!({"a": [1, {"b": null}]}))).unwrap();
        let want = "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ]\n}";
        assert_eq!(fs::read_to_string(settings_file(dir.path())).unwrap(), want);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_settings_file_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles-settings.json");
        fs::write(&real, "{}").unwrap();
        let claude = dir.path().join("claude");
        fs::create_dir_all(&claude).unwrap();
        std::os::unix::fs::symlink(&real, settings_file(&claude)).unwrap();
        write_settings(&claude, &obj(json!({"a": 1}))).unwrap();
        let link = fs::symlink_metadata(settings_file(&claude)).unwrap();
        assert!(link.file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "{\n  \"a\": 1\n}");
    }

    #[test]
    fn a_byte_order_mark_is_no_reason_to_refuse_a_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(settings_file(dir.path()), "\u{feff}{\"model\": \"x\"}").unwrap();
        assert_eq!(read_settings(dir.path()).unwrap()["model"], "x");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_nothing_is_no_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone"), settings_file(dir.path())).unwrap();
        assert!(read_settings(dir.path()).is_err());
        assert!(install_into(dir.path(), Path::new(HOOK)).is_err());
        let link = fs::symlink_metadata(settings_file(dir.path())).unwrap();
        assert!(link.file_type().is_symlink(), "the link was replaced");
    }

    #[test]
    fn a_broken_profile_is_skipped_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("system");
        let (broken, good) = (dir.path().join("p1"), dir.path().join("p2"));
        fs::create_dir_all(&broken).unwrap();
        fs::write(settings_file(&broken), "{nope").unwrap();
        let profiles = [broken.clone(), good.clone()];
        let nowhere = dir.path().join("claude-profiles");
        enable(&claude, &profiles).unwrap();
        refresh(&claude, &profiles).unwrap();
        assert_eq!(fs::read_to_string(settings_file(&broken)).unwrap(), "{nope");
        assert!(has(&read_settings(&good).unwrap()));
        disable(&claude, &profiles, &nowhere).unwrap();
        assert_eq!(fs::read_to_string(settings_file(&broken)).unwrap(), "{nope");
        assert!(!has(&read_settings(&good).unwrap()));
        // The broken one may still name the hook, so its copy stays.
        assert!(hook_path(&claude).is_file());
        disable(&claude, &profiles[1..], &nowhere).unwrap();
        assert!(!hook_path(&claude).exists());
    }

    /// #419: a removed account keeps its folder, and a pane may still run Claude Code in it.
    #[test]
    fn disable_unregisters_every_profile_folder_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("system");
        let root = dir.path().join("claude-profiles");
        let removed = root.join("gone");
        enable(&claude, std::slice::from_ref(&removed)).unwrap();
        // Out of the config: only its folder on disk still names the hook.
        disable(&claude, &[], &root).unwrap();
        assert!(!has(&read_settings(&removed).unwrap()));
        assert!(!hook_path(&claude).exists());
        // One on disk that cannot be read may still name it: the copy stays.
        enable(&claude, std::slice::from_ref(&removed)).unwrap();
        fs::write(settings_file(&removed), "{nope").unwrap();
        disable(&claude, &[], &root).unwrap();
        assert!(hook_path(&claude).is_file());
    }

    /// #510: a Claude folder the hook's command could not name as it is gets nothing: the switch
    /// fails, and neither the start's self-heal nor an account registers it.
    #[test]
    fn a_folder_the_command_cannot_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let relative = Path::new("no-such-folder-510").join(".claude");
        let named = ["a\"b", "a$b", "a`b", "a%b"].map(|n| dir.path().join(n).join(".claude"));
        for claude in named.iter().chain([&relative]) {
            assert!(enable(claude, &[]).is_err(), "{claude:?}");
            assert!(refresh(claude, &[]).is_err(), "{claude:?}");
            let account = dir.path().join("account");
            assert!(install_into(&account, &hook_path(claude)).is_err(), "{claude:?}");
            assert!(!claude.exists() && !settings_file(&account).exists(), "{claude:?}");
        }
    }

    #[test]
    fn a_broken_main_settings_file_fails_enable_and_is_not_touched() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(settings_file(dir.path()), "[1]").unwrap();
        assert!(enable(dir.path(), &[]).is_err());
        refresh(dir.path(), &[]).unwrap();
        assert_eq!(fs::read_to_string(settings_file(dir.path())).unwrap(), "[1]");
    }

    /// The file as shipped (Electron's 27932 bytes plus #273, #291, #379, #398, #418, #679 and
    /// #739): no line ending converted.
    #[test]
    fn the_hook_is_shipped_byte_for_byte() {
        assert_eq!(HOOK_JS.len(), 43072);
        assert!(!HOOK_JS.contains('\r'));
        assert!(HOOK_JS.starts_with("#!/usr/bin/env node\n"));
        assert!(HOOK_JS.contains(r"'\x1b]777;manifold;'"));
    }

    #[test]
    fn the_hook_lives_where_electron_puts_it() {
        let want = Path::new("h").join("manifold-pulse").join("hook.cjs");
        assert_eq!(hook_path(Path::new("h")), want);
    }

    /// Node's `path.join` spelling, string for string: `Path` equality would ignore separators.
    #[test]
    fn a_folder_is_spelled_as_node_spells_it() {
        let win = [
            ("C:/Users/x/.claude-work", r"C:\Users\x\.claude-work"),
            (r"C:\a\.\b\..\c\\", r"C:\a\c"),
            (r"C:\..\a", r"C:\a"),
            (r"\\server\share\.claude", r"\\server\share\.claude"),
            ("a/../../b", r"..\b"),
            ("", "."),
        ];
        for (dir, want) in win {
            assert_eq!(node_normalize(dir, true), want, "{dir}");
        }
        let posix = [("/h//x/./y/../.claude/", "/h/x/.claude"), ("/../a", "/a"), (r"a\b", r"a\b")];
        for (dir, want) in posix {
            assert_eq!(node_normalize(dir, false), want, "{dir}");
        }
        let hook = hook_path(Path::new("x/./y/../.claude")).to_string_lossy().into_owned();
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(hook, format!("x{sep}.claude{sep}manifold-pulse{sep}hook.cjs"));
    }

    /// `hooks: null` in the middle of a file reads as absent, so the registration goes last, as
    /// in Electron (`delete`, then the spread appends the key).
    #[test]
    fn a_null_hooks_key_moves_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(settings_file(dir.path()), r#"{"a": 1, "hooks": null, "b": 2}"#).unwrap();
        let hook = dir.path().join("manifold-pulse").join("hook.cjs");
        install_into(dir.path(), &hook).unwrap();
        let text = fs::read_to_string(settings_file(dir.path())).unwrap();
        let head = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"hooks\": {\n    \"PreToolUse\": [";
        assert!(text.starts_with(head), "{text}");
    }
}
