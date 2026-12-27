//! The hook in Claude Code's `settings.json`. The file also belongs to Claude Code and other tools,
//! so only what is ours is touched, a file that cannot be understood is never written, and nothing
//! is written when nothing changed.
//!
//! The app under its former name has a hook of its own in the same file, in a folder of its own
//! ([`OLD_MARKER`]). While that app is here, its hook is a foreign one like any other: both are
//! registered, and [`crate::hook`] sees to it that one of them answers in a pane. Once it is gone,
//! its registration goes too ([`retire_former`]).
//!
//! # The program
//!
//! What Claude Code runs is a copy of the app's helper in its own folder ([`hook_path`]). That path
//! stays right wherever the app is moved or updated to, and a hook that runs just then holds up
//! neither an update nor the uninstall: the app's own files are not in use by it. An older version
//! put a script for Node.js there; its registrations are replaced where they are, and the script
//! stays, as a Claude Code that has been running since still calls it.

use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::{env, fmt};
use trunkr_config::atomic::{sweep_orphan_tmps, write_atomic, write_program};
use trunkr_config::format::{parse, to_pretty};
use trunkr_core::names;

use crate::uninstall::subfolders;

/// Every command of ours contains it: it is the folder the hook is installed in.
pub const MARKER: &str = names::PULSE_DIR;
/// Every command of the former app's hook contains it.
pub const OLD_MARKER: &str = names::OLD_PULSE_DIR;

/// What the helper is run with to be the hook; one of [`EVENTS`]' words follows, or [`USAGE_ARG`].
pub const PULSE_ARG: &str = "--pulse";
/// The hook's worker, which asks for the plan's usage ([`crate::hook::Hook::refresh_usage`]).
pub const USAGE_ARG: &str = "usage-refresh";

/// Claude Code's event, the hook's word for it, and the matcher Claude Code requires on the tool
/// events. One that does not know a name here drops the whole file: `StopFailure` is the newest of
/// them (2.1.78; `PermissionRequest` came with 2.0.45).
const EVENTS: [(&str, &str, Option<&str>); 12] = [
    ("PreToolUse", "pre", Some("*")),
    ("PermissionRequest", "ask", Some("*")),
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

/// The event a hook was run for: `word`, its argument, if that is one of [`EVENTS`]. Without an
/// argument the one the payload names, `claudes` ([`handler`] says when).
pub(crate) fn event_arg(word: Option<&str>, claudes: &str) -> Option<&'static str> {
    let is = |(event, arg, _): &&(&str, &'static str, _)| match word {
        Some(word) => word == *arg,
        None => claudes == *event,
    };
    EVENTS.iter().find(is).map(|&(_, arg, _)| arg)
}

type Settings = Map<String, Value>;

/// The settings.json as it was before our first edit, beside it ([`write_settings`]). The former
/// app's own copy is older still: beside that one, none is made.
pub const SETTINGS_BACKUP: &str = names::CLAUDE_SETTINGS_BACKUP;

/// The program Claude Code runs: `<claude dir>/<MARKER>/<MARKER>` (`.exe` on Windows), spelled as
/// Node's `path.join` spells it: one spelling, whatever `CLAUDE_CONFIG_DIR` says, so the registration
/// is not written again at every start.
pub fn hook_path(claude_dir: &Path) -> PathBuf {
    let dir = node_normalize(&claude_dir.to_string_lossy(), cfg!(windows));
    PathBuf::from(dir).join(MARKER).join(format!("{MARKER}{}", env::consts::EXE_SUFFIX))
}

/// Whether this process is the copy at a [`hook_path`], whatever it was called with. Linux adds a word
/// to the name of a program that was replaced since it started.
pub fn is_hook(program: &Path) -> bool {
    program.file_name().is_some_and(|name| name.to_string_lossy().starts_with(MARKER))
}

/// What only a command that runs the program contains; an older version's names a script.
fn program_marker() -> String {
    format!("{MARKER}/{MARKER}")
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

/// Whether a hook's command contains `marker`. Total over junk a foreign tool left in the shared
/// file: a junk entry simply has none.
fn is_marked(hook: &Value, marker: &str) -> bool {
    hook.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(marker))
}

/// A group is ours when one of its commands contains the marker.
fn is_ours(group: &Value) -> bool {
    has_marked(group, MARKER)
}

fn has_marked(group: &Value, marker: &str) -> bool {
    let hooks = group.get("hooks").and_then(Value::as_array);
    hooks.is_some_and(|hooks| hooks.iter().any(|h| is_marked(h, marker)))
}

/// `group` without the hooks `marker` marks; `None` when it has no other. A tool that sorts the
/// file by matcher puts another's hook into our group.
fn others_in(group: &Value, marker: &str) -> Option<Value> {
    let mut rest = group.clone();
    let hooks = rest.get_mut("hooks").and_then(Value::as_array_mut)?;
    hooks.retain(|h| !is_marked(h, marker));
    (!hooks.is_empty()).then_some(rest)
}

/// An event's group list; `null` counts as empty.
fn groups(v: &Value) -> &[Value] {
    v.as_array().map_or(&[][..], Vec::as_slice)
}

/// A group list the transforms can walk: `null`, or a list of objects.
fn walkable(list: &Value) -> bool {
    list.is_null() || list.as_array().is_some_and(|l| l.iter().all(Value::is_object))
}

/// The groups without the hooks `marker` marks, or `None` when that emptied the event. A list that
/// was empty already stays (#157): it is a foreign key, not ours to delete.
fn without(all: &[Value], marker: &str) -> Option<Value> {
    let kept = all
        .iter()
        .filter_map(|g| if has_marked(g, marker) { others_in(g, marker) } else { Some(g.clone()) });
    let kept: Vec<Value> = kept.collect();
    (!kept.is_empty() || all.is_empty()).then_some(Value::Array(kept))
}

/// Whether every shell reads `c` in a path as it is.
fn plain(c: char) -> bool {
    c.is_alphanumeric() || "_-.:/~".contains(c)
}

/// `hook` as a command writes it: with `/` on Windows too, which every shell there reads as it is.
fn slashed(hook: &str) -> String {
    if cfg!(windows) { hook.replace('\\', "/") } else { hook.to_owned() }
}

/// The entry that runs the program at `hook` for the event `arg`.
///
/// Since 2.1.139 Claude Code starts `command` with `args` itself, no shell between them, which takes
/// a third of the time Git Bash does and a tenth of PowerShell's. An older version knows no `args` and
/// gives `command` to a shell: a bare path starts the program there too, which then takes the event
/// from its payload ([`event_arg`]). So a path that every shell reads as it is stands there bare.
///
/// Any other (a space in the user's name) would break in the older ones, down to a prompt that is held
/// back, and goes to the shell in all of them. On Windows without quotes: that shell is Git Bash,
/// but PowerShell where there is none, which takes a quoted path for a text and not for a program.
/// Both find the file by `?` in place of what they would read otherwise.
fn handler(hook: &str, arg: &str) -> Value {
    let hook = slashed(hook);
    if hook.chars().all(plain) {
        return json!({"type": "command", "command": hook, "args": [PULSE_ARG, arg]});
    }
    let named = if cfg!(windows) {
        hook.replace(|c| !plain(c), "?")
    } else {
        format!("'{}'", hook.replace('\'', r"'\''"))
    };
    json!({"type": "command", "command": format!("{named} {PULSE_ARG} {arg}")})
}

fn group(hook: &str, arg: &str, matcher: Option<&str>) -> Value {
    let mut g = json!({"hooks": [handler(hook, arg)]});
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
                        continue;
                    }
                    next.extend(others_in(g, MARKER));
                    if !inserted {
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
                if let Some(kept) = without(all, MARKER) {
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
    remove_marked(settings, MARKER)
}

fn remove_marked(settings: &Settings, marker: &str) -> Settings {
    let mut next = settings.clone();
    let Some(existing) = settings.get("hooks").and_then(Value::as_object) else { return next };
    let hooks: Settings = existing
        .iter()
        .filter_map(|(event, list)| without(groups(list), marker).map(|kept| (event.clone(), kept)))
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
/// edit keeps the file as it was in [`SETTINGS_BACKUP`], once, never a rolling copy.
pub fn write_settings(dir: &Path, settings: &Settings) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("settings.json");
    let bak = dir.join(SETTINGS_BACKUP);
    let former = dir.join(names::OLD_CLAUDE_SETTINGS_BACKUP);
    if path.exists() && !bak.exists() && !former.exists() {
        fs::copy(&path, &bak)?;
    }
    // A link (into a dotfiles repo) stays a link: the file it points at is written.
    let path = fs::canonicalize(&path).unwrap_or(path);
    write_atomic(&path, to_pretty(settings).as_bytes())
}

/// Applies `change` to `dir`'s settings.json and writes the result unless it is the same.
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

/// Refuses a hook path no command can name (#510): a relative one is another file wherever Claude
/// Code happens to run, and the `?` of [`handler`] finds folders on Windows, but no server and none
/// of its shares.
fn command_safe(hook: &Path) -> io::Result<()> {
    let path = slashed(&hook.to_string_lossy());
    let share = path.strip_prefix("//").filter(|_| cfg!(windows)).unwrap_or_default();
    if hook.is_relative() || !share.split('/').take(2).all(|name| name.chars().all(plain)) {
        let why = format!("{hook:?}: no path for the hook command");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    Ok(())
}

/// Takes our groups out of `dir`'s settings.json, and the former app's, for "Delete my data", which
/// deletes both hooks: a registration left without its file fails at every event. A missing file
/// stays missing.
pub fn unregister(dir: &Path) -> io::Result<()> {
    update(dir, |settings| remove_marked(&remove(settings), OLD_MARKER))
}

/// Takes the former app's hook, and no other, out of the settings.json of `claude_dir` and of every
/// login profile of `profiles`: only where that app is gone, as its hook then only costs a start of
/// Node.js at every event. The hook's file stays: a Claude Code that has been running since still
/// calls it. Best effort, as [`refresh`].
pub fn retire_former(claude_dir: &Path, profiles: &[PathBuf]) {
    for dir in profiles.iter().map(PathBuf::as_path).chain([claude_dir]) {
        let _ = update(dir, |settings| remove_marked(settings, OLD_MARKER));
    }
}

/// The program the hook is a copy of.
pub struct Program<'a> {
    /// The app's helper.
    pub helper: &'a Path,
    /// Whether a program runs here and answers as the hook does: a policy or a virus scanner may
    /// keep a new one from starting.
    pub runs: &'a dyn Fn(&Path) -> io::Result<()>,
}

/// Why the hook is not on.
#[derive(Debug)]
pub enum Failure {
    /// Its program is not in Claude Code's folder, or does not run there.
    Program(io::Error),
    /// Claude Code's settings.json was not changed.
    Settings(io::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Program(e) => write!(f, "its program does not run: {e}"),
            Failure::Settings(e) => write!(f, "settings.json: {e}"),
        }
    }
}

/// Copies `helper` to `hook`, unless it is there byte for byte.
fn copy_program(helper: &Path, hook: &Path) -> io::Result<()> {
    // What an update moved out of the way while it ran.
    sweep_orphan_tmps(hook);
    let bytes = fs::read(helper)?;
    if !fs::read(hook).is_ok_and(|there| there == bytes) {
        hook.parent().map_or(Ok(()), fs::create_dir_all)?;
        write_program(hook, &bytes)?;
    }
    Ok(())
}

/// The hook of `claude_dir`, in place and found to run. Where it does not, no settings.json names it
/// any more: Claude Code would report a failure at every event, or hold back a tool for it. An
/// older version's registration stays then, which may well work.
fn ready(claude_dir: &Path, profiles: &[PathBuf], program: &Program) -> Result<PathBuf, Failure> {
    let hook = hook_path(claude_dir);
    let placed = command_safe(&hook).and_then(|()| {
        let copied = copy_program(program.helper, &hook);
        if let Err(e) = &copied {
            log::warn!("pulse: the hook's program was not copied: {e}");
        }
        // The one from before does as well where it cannot be replaced.
        (program.runs)(&hook).map_err(|e| copied.err().unwrap_or(e))
    });
    placed.map(|()| hook).map_err(|e| {
        for dir in profiles.iter().map(PathBuf::as_path).chain([claude_dir]) {
            let _ = update(dir, |settings| remove_marked(settings, &program_marker()));
        }
        Failure::Program(e)
    })
}

/// Pulse switched on: the hook in place and registered in `claude_dir` and in every login
/// profile of `profiles`. An error of the main registration is returned (the switch goes back
/// off); a profile that cannot be written is skipped.
pub fn enable(claude_dir: &Path, profiles: &[PathBuf], program: &Program) -> Result<(), Failure> {
    let hook = ready(claude_dir, profiles, program)?;
    install_into(claude_dir, &hook).map_err(Failure::Settings)?;
    for dir in profiles {
        let _ = install_into(dir, &hook);
    }
    Ok(())
}

/// Pulse switched off: our groups out of every settings.json, and the program deleted. Besides
/// `profiles`, every folder in `profiles_root` (`claude-profiles`) is unregistered, as the
/// uninstall does: a removed account keeps its folder, and a pane may still run in it (#419). A
/// profile that cannot be written keeps the program: it may still name it, and Claude Code would
/// fail on every event there without it.
pub fn disable(claude_dir: &Path, profiles: &[PathBuf], profiles_root: &Path) -> io::Result<()> {
    update(claude_dir, remove)?;
    let mut all_out = true;
    let on_disk = subfolders(profiles_root);
    for dir in profiles.iter().chain(&on_disk) {
        all_out &= update(dir, remove).is_ok();
    }
    if all_out {
        let hook = hook_path(claude_dir);
        let _ = fs::remove_file(&hook);
        // What an update moved out of the way while it ran.
        sweep_orphan_tmps(&hook);
    }
    Ok(())
}

/// The start-up self-heal of an enabled Pulse: the program can lag an update, and the
/// registration can vanish (the file is shared; `enabled` can arrive by sync from a device where it
/// was never installed). Best effort: a settings.json that cannot be written is left as it is, and
/// only a hook that cannot run here is an error.
pub fn refresh(claude_dir: &Path, profiles: &[PathBuf], program: &Program) -> Result<(), Failure> {
    let hook = ready(claude_dir, profiles, program)?;
    for dir in profiles.iter().map(PathBuf::as_path).chain([claude_dir]) {
        let _ = install_into(dir, &hook);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Failure, MARKER, OLD_MARKER, Program, Settings, add, command_safe, disable, groups,
        handler, hook_path, install_into, is_hook, is_ours, node_normalize, read_settings, remove,
        retire_former, unregister, write_settings,
    };
    use serde_json::{Map, Value, json};
    use std::path::{Path, PathBuf};
    use std::{fs, io};
    use trunkr_core::names;

    /// OpenCode's plugin runs in the agent and writes the stored names out: the same ones as
    /// `names.rs`, or a pane goes silent.
    #[test]
    fn the_plugin_says_the_names_of_names_rs() {
        let osc = |name: &str| format!("'\\x1b]777;{name}'");
        let var = |name: &str| format!("env.{name}");
        let plugin = [
            osc(names::PULSE_OSC),
            osc(names::OLD_PULSE_OSC),
            var(names::PANE_ID_VAR),
            var(names::OLD_PANE_ID_VAR),
            format!("'./{}'", names::OLD_OPENCODE_PLUGIN),
        ];
        for word in plugin {
            assert!(crate::opencode::PLUGIN_JS.contains(&word), "opencode-plugin.js has no {word}");
        }
    }

    /// Where the hook is in these tests.
    fn hook() -> String {
        format!("/x/{MARKER}/{MARKER}")
    }

    /// A helper `text` that runs (or not) wherever it is copied to.
    fn with<T>(text: &str, runs: bool, change: impl FnOnce(&Program) -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper");
        fs::write(&helper, text).unwrap();
        let answers = |program: &Path| match runs && program.is_file() {
            true => Ok(()),
            false => Err(io::Error::other("refused")),
        };
        change(&Program { helper: &helper, runs: &answers })
    }

    fn enable(claude: &Path, profiles: &[PathBuf]) -> Result<(), Failure> {
        with("program", true, |program| super::enable(claude, profiles, program))
    }

    fn refresh(claude: &Path, profiles: &[PathBuf]) -> Result<(), Failure> {
        with("program", true, |program| super::refresh(claude, profiles, program))
    }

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
        json!({"hooks": [{"type": "command", "command": hook(), "args": ["--pulse", arg]}]})
    }

    fn foreign(name: &str) -> Value {
        group(format!("node \"/other/{name}.cjs\" run"))
    }

    /// Ours as an older version registered it.
    fn stale(arg: &str) -> Value {
        group(format!("node \"/old/{MARKER}/hook.cjs\" {arg}"))
    }

    /// The former app's hook, as that app registers it.
    fn formers(arg: &str) -> Value {
        group(format!("node \"/x/{OLD_MARKER}/hook.cjs\" {arg}"))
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
        let once = add(&obj(json!({"hooks": {"Custom": []}})), &hook());
        assert_eq!(add(&once, &hook()), once);
        assert_eq!(once["hooks"]["Custom"], json!([]));
    }

    /// #286: a group of ours is replaced where it sat, so re-registering changes nothing.
    #[test]
    fn add_replaces_ours_in_place() {
        let first = obj(json!({"hooks": {"SessionStart": [ours("start"), foreign("a")]}}));
        let want = json!([ours("start"), foreign("a")]);
        assert_eq!(add(&first, &hook())["hooks"]["SessionStart"], want);
        let list = json!([foreign("a"), ours("start"), foreign("b")]);
        let middle = obj(json!({"hooks": {"SessionStart": list}}));
        assert_eq!(add(&middle, &hook())["hooks"]["SessionStart"], list);
    }

    #[test]
    fn add_collapses_stale_copies_of_ours_at_the_first_ones_place() {
        let list = json!([stale("start"), foreign("a"), stale("start")]);
        let s = obj(json!({"hooks": {"SessionStart": list}}));
        let want = json!([ours("start"), foreign("a")]);
        assert_eq!(add(&s, &hook())["hooks"]["SessionStart"], want);
    }

    #[test]
    fn add_strips_ours_from_an_event_it_no_longer_registers() {
        let s = obj(json!({"hooks": {"Custom": [stale("old"), foreign("a")]}}));
        let next = add(&s, &hook());
        assert_eq!(next["hooks"]["Custom"], json!([foreign("a")]));
        assert_eq!(next["hooks"]["SessionStart"], json!([ours("start")]));
    }

    #[test]
    fn add_registers_every_event_with_a_matcher_only_on_tool_events() {
        let next = add(&Map::new(), &hook());
        let events = [
            ("PreToolUse", "pre"),
            ("PermissionRequest", "ask"),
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
            assert_eq!(group["hooks"], ours(arg)["hooks"]);
            assert_eq!(super::event_arg(None, event), Some(arg));
            assert_eq!(super::event_arg(Some(arg), ""), Some(arg));
            let tool = event.ends_with("ToolUse") || event == "PermissionRequest";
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
        let next = add(&s, &hook());
        assert_eq!(next["model"], "opus");
        let pre = next["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0], other);
        assert_eq!(pre[1]["hooks"], ours("pre")["hooks"]);
    }

    /// The text JavaScript's `JSON.stringify(settings, null, 2)` writes, key order included, as
    /// Claude Code writes the file.
    #[test]
    fn writes_the_file_as_javascript_does() {
        let text = trunkr_config::format::to_pretty(&add(&obj(json!({"model": "opus"})), &hook()));
        let head = [
            "{",
            "  \"model\": \"opus\",",
            "  \"hooks\": {",
            "    \"PreToolUse\": [",
            "      {",
            "        \"hooks\": [",
            "          {",
            "            \"type\": \"command\",",
            "            \"command\": \"<hook>\",",
            "            \"args\": [",
            "              \"--pulse\",",
            "              \"pre\"",
            "            ]",
            "          }",
            "        ],",
            "        \"matcher\": \"*\"",
            "      }",
            "    ],",
            "    \"PermissionRequest\": [",
        ]
        .join("\n")
        .replace("<hook>", &hook());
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
        let next = add(&s, &hook());
        assert!(has(&next));
        assert_eq!(next["hooks"]["SessionStart"][0], junk);
        let mixed = json!({"hooks": [null, ours("start")["hooks"][0]]});
        assert!(has(&obj(json!({"hooks": {"SessionStart": [mixed]}}))));
    }

    /// A hook another tool put into our group is not ours to drop, whether ours goes or is
    /// written again.
    #[test]
    fn another_hook_in_our_group_stays() {
        let both = json!({"matcher": "*", "hooks": [
            stale("pre")["hooks"][0],
            {"type": "command", "command": "node o.js"},
        ]});
        let other = json!({"matcher": "*", "hooks": [{"type": "command", "command": "node o.js"}]});
        let s = obj(json!({"hooks": {"PreToolUse": [both]}}));
        assert_eq!(hooks_of(&remove(&s)), json!({"PreToolUse": [other]}));
        let next = add(&s, &hook());
        let ours = add(&Map::new(), &hook())["hooks"]["PreToolUse"][0].clone();
        assert_eq!(next["hooks"]["PreToolUse"], json!([other, ours]));
        assert_eq!(add(&next, &hook()), next);
    }

    /// The former app installed beside this one: neither switching Pulse on, nor a start, nor
    /// switching it off touches its hook; what it does to the file is the same the other way
    /// round, as each knows its own marker only.
    #[test]
    fn the_former_apps_hook_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join(".claude");
        let theirs = json!({"model": "opus", "hooks": {
            "PreToolUse": [formers("pre")], "Stop": [formers("stop"), foreign("a")],
        }});
        write_settings(&claude, &obj(theirs.clone())).unwrap();
        let former_hook = claude.join(OLD_MARKER).join("hook.cjs");
        fs::create_dir_all(former_hook.parent().unwrap()).unwrap();
        fs::write(&former_hook, "theirs").unwrap();

        enable(&claude, &[]).unwrap();
        refresh(&claude, &[]).unwrap();
        let settings = read_settings(&claude).unwrap();
        let stop = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop[..2], [formers("stop"), foreign("a")]);
        assert!(stop.len() == 3 && is_ours(&stop[2]));
        assert_eq!(settings["hooks"]["PreToolUse"][0], formers("pre"));
        assert!(!OLD_MARKER.contains(MARKER) && !MARKER.contains(OLD_MARKER));

        disable(&claude, &[], &dir.path().join("claude-profiles")).unwrap();
        assert_eq!(Value::Object(read_settings(&claude).unwrap()), theirs);
        assert_eq!(fs::read_to_string(&former_hook).unwrap(), "theirs");

        // Only the deletion of all data, which deletes both hooks' files, takes both out.
        enable(&claude, &[]).unwrap();
        unregister(&claude).unwrap();
        let rest = json!({"model": "opus", "hooks": {"Stop": [foreign("a")]}});
        assert_eq!(Value::Object(read_settings(&claude).unwrap()), rest);
    }

    /// The former app gone: its hook leaves the settings and ours stays, once in each event. Its
    /// file stays for a Claude Code that still runs, and nothing is written a second time.
    #[test]
    fn a_former_app_that_is_gone_leaves_no_registration() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, account) = (dir.path().join(".claude"), dir.path().join("account"));
        for folder in [&claude, &account] {
            let theirs =
                json!({"hooks": {"Stop": [formers("stop"), foreign("a")], "Old": [formers("x")]}});
            write_settings(folder, &obj(theirs)).unwrap();
        }
        let former_hook = claude.join(OLD_MARKER).join("hook.cjs");
        fs::create_dir_all(former_hook.parent().unwrap()).unwrap();
        fs::write(&former_hook, "theirs").unwrap();
        let accounts = std::slice::from_ref(&account);
        refresh(&claude, accounts).unwrap();
        retire_former(&claude, accounts);
        for folder in [&claude, &account] {
            let settings = read_settings(folder).unwrap();
            assert!(!Value::Object(settings.clone()).to_string().contains(OLD_MARKER));
            let stop = settings["hooks"]["Stop"].as_array().unwrap();
            assert!(stop.len() == 2 && stop[0] == foreign("a") && is_ours(&stop[1]));
            assert!(settings["hooks"].get("Old").is_none());
        }
        assert!(former_hook.is_file());
        let compact = serde_json::to_string(&read_settings(&claude).unwrap()).unwrap();
        fs::write(settings_file(&claude), &compact).unwrap();
        retire_former(&claude, accounts);
        assert_eq!(fs::read_to_string(settings_file(&claude)).unwrap(), compact);
    }

    /// The former app's copy of the file is from before either app: no second one beside it, which
    /// would hold that app's registration.
    #[test]
    fn beside_the_former_apps_backup_none_is_made() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(settings_file(dir.path()), "{}").unwrap();
        fs::write(dir.path().join(names::OLD_CLAUDE_SETTINGS_BACKUP), "{\"a\": 1}").unwrap();
        enable(dir.path(), &[]).unwrap();
        assert!(!dir.path().join(names::CLAUDE_SETTINGS_BACKUP).exists());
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
        assert_eq!(fs::read_to_string(&hook).unwrap(), "program");
        let settings = read_settings(&claude).unwrap();
        assert!(has(&settings));
        let entry = handler(&hook.to_string_lossy(), "stop");
        assert_eq!(settings["hooks"]["Stop"][0]["hooks"], json!([entry]));
        // There was no file before, so there is nothing to keep.
        assert!(!claude.join(names::CLAUDE_SETTINGS_BACKUP).exists());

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
        let bak = claude.join(names::CLAUDE_SETTINGS_BACKUP);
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
        assert!(install_into(dir.path(), Path::new(&hook())).is_err());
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
        // The one an update moved out of the way while it ran.
        let old = format!("{MARKER}{}.{}.1.tmp", std::env::consts::EXE_SUFFIX, std::process::id());
        fs::write(claude.join(MARKER).join(old), "older").unwrap();
        // Out of the config: only its folder on disk still names the hook.
        disable(&claude, &[], &root).unwrap();
        assert!(!has(&read_settings(&removed).unwrap()));
        assert_eq!(fs::read_dir(claude.join(MARKER)).unwrap().count(), 0);
        // One on disk that cannot be read may still name it: the copy stays.
        enable(&claude, std::slice::from_ref(&removed)).unwrap();
        fs::write(settings_file(&removed), "{nope").unwrap();
        disable(&claude, &[], &root).unwrap();
        assert!(hook_path(&claude).is_file());
    }

    /// #510: a Claude folder no command can name gets nothing: the switch fails, and neither the
    /// start's self-heal nor an account registers it.
    #[test]
    fn a_folder_no_command_can_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let claude = Path::new("no-such-folder-510").join(".claude");
        assert!(enable(&claude, &[]).is_err());
        assert!(refresh(&claude, &[]).is_err());
        let account = dir.path().join("account");
        assert!(install_into(&account, &hook_path(&claude)).is_err());
        assert!(!claude.exists() && !settings_file(&account).exists());
        let named = |folder: &str| command_safe(&hook_path(Path::new(folder))).is_ok();
        if cfg!(windows) {
            assert!(named(r"C:\Ca$h 100%\.claude") && named(r"\\server\homes\a b\.claude"));
            assert!(!named(r"\\server\home$\me\.claude") && !named(r"\\server\my homes\.claude"));
        } else {
            assert!(named("/home/ca$h \"100%\"/.claude") && named("//home/a b/.claude"));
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

    #[test]
    fn the_hook_lives_in_the_claude_folder() {
        let name = if cfg!(windows) { "trunkr-pulse.exe" } else { "trunkr-pulse" };
        let hook = hook_path(Path::new("h"));
        assert_eq!(hook, Path::new("h").join(names::PULSE_DIR).join(name));
        assert!(is_hook(&hook) && !is_hook(Path::new("/app/trunkr-askpass")));
        assert!(is_hook(Path::new("/h/trunkr-pulse/trunkr-pulse (deleted)")));
    }

    /// A path every shell reads as it is starts without one, or bare in a Claude Code that knows no
    /// `args`; any other is spelled for the shell that gets it.
    #[test]
    fn a_path_a_shell_would_read_otherwise_is_spelled_for_it() {
        let bare =
            |path: &str| json!({"type": "command", "command": path, "args": ["--pulse", "pre"]});
        let in_shell = |command: &str| json!({"type": "command", "command": command});
        if cfg!(windows) {
            let plain = "C:/Users/Müller-1/.claude_x/MAX~1/trunkr-pulse.exe";
            assert_eq!(handler(&plain.replace('/', "\\"), "pre"), bare(plain));
            let odd = r"C:\Users\Max Müller (x) & [y]'s\.claude\trunkr-pulse.exe";
            let found = "C:/Users/Max?Müller??x?????y??s/.claude/trunkr-pulse.exe --pulse pre";
            assert_eq!(handler(odd, "pre"), in_shell(found));
        } else {
            let plain = "/home/müller-1/.claude_x/trunkr-pulse";
            assert_eq!(handler(plain, "pre"), bare(plain));
            let found = r"'/home/max müller'\''s/a\b/trunkr-pulse' --pulse pre";
            assert_eq!(handler("/home/max müller's/a\\b/trunkr-pulse", "pre"), in_shell(found));
        }
    }

    /// An older version's registration, which needs Node.js, is replaced where it is. Its script
    /// stays: a Claude Code that has been running since still calls it.
    #[test]
    fn an_older_versions_registration_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join(MARKER).join("hook.cjs");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "// older").unwrap();
        let list = json!({"hooks": {"Stop": [foreign("a"), stale("stop"), foreign("b")]}});
        write_settings(dir.path(), &obj(list)).unwrap();
        refresh(dir.path(), &[]).unwrap();
        let entry = handler(&hook_path(dir.path()).to_string_lossy(), "stop");
        let stop = read_settings(dir.path()).unwrap()["hooks"]["Stop"].clone();
        assert_eq!(stop, json!([foreign("a"), {"hooks": [entry]}, foreign("b")]));
        disable(dir.path(), &[], &dir.path().join("claude-profiles")).unwrap();
        assert_eq!(fs::read_to_string(&script).unwrap(), "// older");
        assert!(!hook_path(dir.path()).exists());
    }

    /// A program that does not run here is named by no settings file, neither at the switch nor at a
    /// start: Claude Code would report it at every event. An older version's hook may still work.
    #[test]
    fn a_program_that_does_not_run_is_not_registered() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, account) = (dir.path().join("claude"), dir.path().join("account"));
        let accounts = std::slice::from_ref(&account);
        let registered = || [&claude, &account].map(|dir| has(&read_settings(dir).unwrap()));
        enable(&claude, accounts).unwrap();
        assert_eq!(registered(), [true; 2]);
        let refused = with("program", false, |program| super::refresh(&claude, accounts, program));
        assert!(matches!(refused, Err(Failure::Program(_))));
        assert_eq!(registered(), [false; 2]);
        let refused = with("program", false, |program| super::enable(&claude, accounts, program));
        assert!(matches!(refused, Err(Failure::Program(_))));
        assert_eq!(registered(), [false; 2]);

        let older = obj(json!({"hooks": {"Stop": [stale("stop"), foreign("a")]}}));
        write_settings(&claude, &older).unwrap();
        let _ = with("program", false, |program| super::refresh(&claude, accounts, program));
        assert_eq!(read_settings(&claude).unwrap(), older);

        // No helper beside the app: the copy from before goes on.
        enable(&claude, accounts).unwrap();
        with("program", true, |program| {
            let gone = Program { helper: Path::new("no-such-helper"), runs: program.runs };
            super::refresh(&claude, accounts, &gone).unwrap();
        });
        assert_eq!(registered(), [true; 2]);
    }

    /// An update's program takes the place of the one before, and is the user's alone to run.
    #[test]
    fn an_update_replaces_the_program() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["one", "two"] {
            with(text, true, |program| super::refresh(dir.path(), &[], program)).unwrap();
            assert_eq!(fs::read_to_string(hook_path(dir.path())).unwrap(), text);
        }
        assert_eq!(fs::read_dir(dir.path().join(MARKER)).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(hook_path(dir.path())).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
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
        let program = format!("{MARKER}{}", std::env::consts::EXE_SUFFIX);
        assert_eq!(hook, format!("x{sep}.claude{sep}{MARKER}{sep}{program}"));
    }

    /// `hooks: null` in the middle of a file reads as absent, so the registration goes last.
    #[test]
    fn a_null_hooks_key_moves_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(settings_file(dir.path()), r#"{"a": 1, "hooks": null, "b": 2}"#).unwrap();
        install_into(dir.path(), &hook_path(dir.path())).unwrap();
        let text = fs::read_to_string(settings_file(dir.path())).unwrap();
        let head = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"hooks\": {\n    \"PreToolUse\": [";
        assert!(text.starts_with(head), "{text}");
    }
}
