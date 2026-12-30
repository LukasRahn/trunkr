//! An install of the app under its former name: what of it moves to the names of now
//! ([`crate::names`]), and in which order. UI-free and without a disk: `trunkr_config::rename`
//! looks, does the steps and is asked again at every start.
//!
//! The rules. What there is decides, nothing is noted down for later: each step is "rename it if
//! nothing is there under the new name", so a start that ended anywhere in between is finished by
//! the next one. Nothing is copied, deleted or written over; what is in the way and not the app's
//! is set aside. The data folder goes last of what lies outside of it: while it still has its old
//! name, there is something to take over, and no trace of that has to be kept anywhere.

use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};

use serde_json::{Map, Value};

use crate::browser_pane::page_went_along;
use crate::{names, path_links};

/// What is at the place of a data folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    Missing,
    Empty,
    /// With a config file in it, under either name.
    Config,
    /// With something else, or one that cannot be looked into.
    Other,
}

/// What is at the place of the app's folder in the home folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Missing,
    /// With the accounts or the prompt queues in it.
    App,
    /// Without either: another computer's app puts pasted pictures here over SSH.
    Other,
}

/// The four places as a start finds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub data: Data,
    pub old_data: Data,
    pub home: Home,
    pub old_home: Home,
}

/// One change. Each is one rename, and each leaves something the next start goes on from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// What is at the home folder's new name and not the app's goes out of the way.
    AsideHome,
    Home,
    /// An empty folder at the data folder's new name goes out of the way.
    AsideData,
    Data,
}

/// Whether a start works on the older install's data folder: until that has its new name, and for
/// good where something else took the name.
pub fn uses_old(seen: &Seen) -> bool {
    match (seen.data, seen.old_data) {
        (_, Data::Missing | Data::Empty) | (Data::Config, _) => false,
        (Data::Missing | Data::Empty | Data::Other, _) => true,
    }
}

/// Whether the app's folder in the home folder is the one with the old name: it goes with the
/// older install's data folder, so without one there it is not this app's (the app before this one
/// had its accounts there too).
pub fn uses_old_home(seen: &Seen) -> bool {
    uses_old(seen) && seen.home != Home::App && seen.old_home != Home::Missing
}

/// The renames that end with everything outside the data folder in place, in this order. The next
/// one only when the last one was done: a program that holds a file keeps the rest waiting too.
/// Where both folders in the home have accounts, there is no rename for the whole: before these,
/// `trunkr_config::rename` moves what is only in the old one.
pub fn plan(seen: &Seen) -> Vec<Step> {
    let mut steps = Vec::new();
    if !uses_old(seen) || seen.data == Data::Other {
        return steps;
    }
    match (seen.home, seen.old_home) {
        (Home::Missing, Home::App | Home::Other) => steps.push(Step::Home),
        (Home::Other, Home::App) => steps.extend([Step::AsideHome, Step::Home]),
        _ => {}
    }
    if seen.data == Data::Empty {
        steps.push(Step::AsideData);
    }
    steps.push(Step::Data);
    steps
}

/// The config file and what belongs to it, by the names in a data folder (`there`): from, to. The
/// sync reset marker comes first: a config without its marker would make the next sync take
/// defaults for the user's wish and delete everywhere. One whose new name is taken stays.
pub fn config_files(there: &[String]) -> Vec<(String, String)> {
    let mut found: Vec<(u8, String, String)> = there
        .iter()
        .filter_map(|name| {
            let rest = name.strip_prefix(names::OLD_CONFIG_FILE)?;
            let order = match rest {
                RESET_SUFFIX => 0,
                "" => 2,
                _ if is_backup(rest) => 1,
                _ => return None,
            };
            Some((order, name.clone(), format!("{}{rest}", names::CONFIG_FILE)))
        })
        .filter(|(_, _, to)| !there.contains(to))
        .collect();
    found.sort();
    found.into_iter().map(|(_, from, to)| (from, to)).collect()
}

/// What the sync reset marker's name adds to its config's.
pub const RESET_SUFFIX: &str = ".sync-reset";

/// `.bak`, or `.<ms>.bak` of a later one.
fn is_backup(rest: &str) -> bool {
    let Some(stamp) = rest.strip_suffix(".bak") else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    stamp.is_empty() || stamp.strip_prefix('.').is_some_and(digits)
}

/// The library's folders in the data folder: from, to.
pub const LIBRARY: [(&str, &str); 2] =
    [(names::OLD_SKILLS_DIR, names::SKILLS_DIR), (names::OLD_PLUGINS_DIR, names::PLUGINS_DIR)];

/// Where what is in the way goes: beside it, under a name with the time.
pub fn aside(path: &Path, now_ms: u64) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".aside-{now_ms}"));
    path.with_file_name(name)
}

/// `p` moved from under `source` to under `target`, for the absolute paths that files keep: either
/// slash, a trailing one or not, without regard to case (NTFS and APFS), and a sibling whose name
/// only starts like `source` is not under it. Anything else comes back as it was.
pub fn rewrite_under(p: &str, source: &Path, target: &Path) -> String {
    let slashed = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_owned();
    let (sp, ss) = (slashed(p), slashed(&source.to_string_lossy()));
    let (lp, ls) = (sp.to_lowercase(), ss.to_lowercase());
    let under = lp == ls || lp.starts_with(&format!("{ls}/"));
    // A lower case of another length (rare letters) would put the cut in the wrong place: such a
    // path stays as it was.
    if p.is_empty() || !under || lp.len() != sp.len() || ls.len() != ss.len() {
        return p.to_owned();
    }
    let rel = sp[ss.len()..].trim_start_matches('/').replace('/', MAIN_SEPARATOR_STR);
    let out: PathBuf = if rel.is_empty() { target.to_owned() } else { target.join(rel) };
    out.to_string_lossy().into_owned()
}

/// A text that is a path, to what `now` says for it. `true` when that is another one.
fn text(v: &mut Value, now: &dyn Fn(&str) -> String) -> bool {
    let Some(old) = v.as_str() else { return false };
    let new = now(old);
    let moved = new != old;
    if moved {
        *v = new.into();
    }
    moved
}

/// The strings under `cwd` and `openRoot`, a tab's `place` and the file a page is of, in a session or a
/// layout tree, however deep: a start command is never touched.
pub(crate) fn follow_in(v: &mut Value, now: &dyn Fn(&str) -> String) -> bool {
    match v {
        Value::Object(map) => map.iter_mut().fold(false, |any, (key, v)| {
            let moved = match &**key {
                "cwd" | "openRoot" | "project" | "folder" | "from" => text(v, now),
                // A pane's page: of a file in one of the folders, maybe.
                "url" => {
                    text(v, &|url| page_went_along(url, now).unwrap_or_else(|| url.to_owned()))
                }
                _ => follow_in(v, now),
            };
            moved | any
        }),
        Value::Array(list) => list.iter_mut().fold(false, |any, v| follow_in(v, now) | any),
        _ => false,
    }
}

/// The folders this device's part of the config keeps (never one that syncs), moved along with
/// `moves` (from, to): the last session's panes, the recent folders, the user's own sounds and SSH
/// keys, and where a saved workspace or a favorite is on this device. `true` when one was.
pub fn move_folders(config: &mut Map<String, Value>, moves: &[(PathBuf, PathBuf)]) -> bool {
    follow_folders(config, &|folder| {
        moves.iter().fold(folder.to_owned(), |p, (from, to)| rewrite_under(&p, from, to))
    })
}

/// [`move_folders`], each folder to what `now` says for it.
pub fn follow_folders(config: &mut Map<String, Value>, now: &dyn Fn(&str) -> String) -> bool {
    let mut any = config.get_mut("lastLayout").is_some_and(|v| follow_in(v, now));
    for v in config.get_mut("recents").and_then(Value::as_array_mut).into_iter().flatten() {
        any |= text(v, now);
    }
    for files in [crate::sound::FILES_KEY, crate::ssh::DEVICE_KEYS] {
        let files = config.get_mut("settings").and_then(|s| s.get_mut(files));
        for v in files.and_then(Value::as_object_mut).into_iter().flat_map(|m| m.values_mut()) {
            any |= text(v, now);
        }
    }
    // Their own paths sync, so this device's link to them says where they are now.
    for entry in path_links::path_issues(config, |_| true) {
        let mut path = Value::from(entry.path);
        if text(&mut path, now) {
            *config = path_links::set_path_link(config, &entry.key, path.as_str());
            any = true;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seen(data: Data, old_data: Data, home: Home, old_home: Home) -> Seen {
        Seen { data, old_data, home, old_home }
    }

    /// The seen places after `step`, as the disk has them then.
    fn after(seen: Seen, step: Step) -> Seen {
        match step {
            Step::AsideHome => Seen { home: Home::Missing, ..seen },
            Step::Home => Seen { home: seen.old_home, old_home: Home::Missing, ..seen },
            Step::AsideData => Seen { data: Data::Missing, ..seen },
            Step::Data => Seen { data: seen.old_data, old_data: Data::Missing, ..seen },
        }
    }

    const DATA: [Data; 4] = [Data::Missing, Data::Empty, Data::Config, Data::Other];
    const HOME: [Home; 3] = [Home::Missing, Home::App, Home::Other];

    /// Every state there can be, stopped after every step: what is left of the plan is the next
    /// start's whole plan, and each state on the way has its data and its accounts in use.
    #[test]
    fn a_stop_after_any_step_is_finished_by_the_next_start() {
        for data in DATA {
            for old_data in DATA {
                for home in HOME {
                    for old_home in HOME {
                        let mut now = seen(data, old_data, home, old_home);
                        let steps = plan(&now);
                        for (n, step) in steps.iter().enumerate() {
                            assert_eq!(plan(&now), steps[n..], "{now:?}");
                            assert!(uses_old(&now), "{now:?}");
                            let accounts = old_home == Home::App && home != Home::App;
                            let moved = now.home == Home::App;
                            assert!(!accounts || moved != uses_old_home(&now), "{now:?}");
                            now = after(now, *step);
                        }
                        assert_eq!(plan(&now), [], "{now:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_new_folder_with_a_config_is_the_one_in_use() {
        // The older app came back and made its own again: both stay as they are.
        let both = seen(Data::Config, Data::Config, Home::App, Home::App);
        assert!(!uses_old(&both) && !uses_old_home(&both));
        assert_eq!(plan(&both), []);
        // A new computer, or one that only had the app before this one: its accounts stay its own.
        for old_data in [Data::Missing, Data::Empty] {
            for old_home in HOME {
                let fresh = seen(Data::Missing, old_data, Home::Missing, old_home);
                assert!(!uses_old(&fresh) && !uses_old_home(&fresh));
                assert_eq!(plan(&fresh), []);
            }
        }
    }

    #[test]
    fn something_else_under_the_new_name_keeps_the_old_folder_in_use() {
        let taken = seen(Data::Other, Data::Config, Home::Missing, Home::App);
        assert!(uses_old(&taken) && uses_old_home(&taken));
        assert_eq!(plan(&taken), []);
    }

    /// A picture pasted from another computer made the new home folder already.
    #[test]
    fn a_home_that_is_not_the_apps_goes_out_of_the_way_of_the_accounts() {
        let pasted = seen(Data::Missing, Data::Config, Home::Other, Home::App);
        assert_eq!(plan(&pasted), [Step::AsideHome, Step::Home, Step::Data]);
        // Without an account to lose, nothing has to go aside.
        let neither = seen(Data::Missing, Data::Config, Home::Other, Home::Other);
        assert_eq!(plan(&neither), [Step::Data]);
    }

    #[test]
    fn the_marker_moves_before_the_config() {
        let there = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let old = names::OLD_CONFIG_FILE;
        let suffixes = |found: Vec<(String, String)>| -> Vec<String> {
            for (from, to) in &found {
                assert_eq!(from.strip_prefix(old), to.strip_prefix(names::CONFIG_FILE));
            }
            found.iter().map(|(from, _)| from[old.len()..].to_owned()).collect()
        };
        let all = there(&[
            old,
            &format!("{old}.1700000000000.bak"),
            &format!("{old}.bak"),
            &format!("{old}{RESET_SUFFIX}"),
            &format!("{old}.77.12.tmp"),
            &format!("{old}.mine.bak"),
            "Local State",
        ]);
        let moved = suffixes(config_files(&all));
        assert_eq!(moved, [RESET_SUFFIX, ".1700000000000.bak", ".bak", ""]);
        // A stop after the marker: the rest of it.
        let half = there(&[old, &format!("{}{RESET_SUFFIX}", names::CONFIG_FILE)]);
        assert_eq!(suffixes(config_files(&half)), [""]);
        // One whose new name is taken is not written over.
        assert_eq!(config_files(&there(&[old, names::CONFIG_FILE])), []);
    }

    #[test]
    fn a_path_moves_only_from_under_the_source() {
        let (s, t) = (Path::new("C:/Users/a/.claude"), Path::new("T"));
        let moved = rewrite_under("C:\\Users\\A\\.claude\\plugins\\x", s, t);
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(moved, format!("T{sep}plugins{sep}x"));
        assert_eq!(rewrite_under("C:/Users/a/.claude/", s, t), "T");
        assert_eq!(
            rewrite_under("C:/Users/a/.claude-backup/x", s, t),
            "C:/Users/a/.claude-backup/x"
        );
        assert_eq!(rewrite_under("D:/elsewhere", s, t), "D:/elsewhere");
        assert_eq!(rewrite_under("", s, t), "");
    }

    #[test]
    fn the_sessions_folders_move_and_nothing_that_syncs() {
        let (old, new) = (Path::new("/c/older"), Path::new("/c/newer"));
        let under = |dir: &Path, name: &str| dir.join(name).to_string_lossy().into_owned();
        let config = |dir: &Path| {
            json!({
                "recents": [under(dir, "themes"), "/work/shop"],
                "workspaces": [{"id": "w", "rootCwd": "/c/older/themes"}],
                "settings": {
                    "startCommand": "/c/older/run.sh",
                    crate::sound::FILES_KEY: {"done": under(dir, "ding.wav")},
                    crate::ssh::DEVICE_KEYS: {"p": under(dir, "key"), "q": ""},
                },
                "lastLayout": {"activeTab": 0, "tabs": [{
                    "openRoot": under(dir, "themes"),
                    "place": {"project": "/work/shop", "folder": under(dir, "themes"),
                        "from": under(dir, "x")},
                    "tree": {"kind": "split", "children": [
                        {"kind": "leaf", "id": "pane-1", "cwd": under(dir, "themes"),
                            "startCommand": "/c/older/run.sh"},
                        {"kind": "leaf", "id": "pane-2", "cwd": "/work/shop"},
                    ]},
                }]},
            })
        };
        let mut moved = config(old).as_object().unwrap().clone();
        let moves = [(old.to_owned(), new.to_owned())];
        assert!(move_folders(&mut moved, &moves));
        // The workspace's own path stays, for the other devices: here it is where it went.
        let links = moved.shift_remove("pathLinks").unwrap();
        assert_eq!(links, json!({"links": {"workspace:w": under(new, "themes")}}));
        assert_eq!(Value::Object(moved.clone()), config(new));
        moved.insert("pathLinks".into(), links);
        assert!(!move_folders(&mut moved, &moves), "again: nothing left to move");
    }
}
