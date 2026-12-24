//! Copy plugins (Electron's `claude-plugins-copy.ts`): the Claude Code plugin set of one config
//! folder copied into another, merging. Only what the target lacks is added; its own plugins,
//! enabled flags and settings.json hooks are never removed or overwritten. It seeds a login
//! account's own `CLAUDE_CONFIG_DIR` from the user's `~/.claude`.
//!
//! Reads come first and the writes after, all or nothing: the source is read leniently (a broken
//! file there adds nothing), the target strictly (a store that exists and does not parse stops
//! everything before a byte is written, so a store that is not understood is never replaced).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use manifold_config::atomic::write_atomic;
use manifold_config::format::{parse, to_pretty};
use serde_json::{Map, Value};

use crate::hooks::{read_object, read_settings, write_settings};

/// What a copy did: plugins added, and plugins the target had already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyResult {
    pub copied: usize,
    pub skipped: usize,
}

/// A source file, or `fallback` when it is missing or does not parse.
fn read_lenient(path: &Path) -> Map<String, Value> {
    let text = fs::read(path).ok();
    let parsed = text.and_then(|t| parse(&String::from_utf8_lossy(&t)).ok());
    match parsed {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// `JSON.stringify(obj, null, 2)`, written atomically.
fn write_json(path: &Path, obj: &Map<String, Value>) -> io::Result<()> {
    write_atomic(path, to_pretty(obj).as_bytes())
}

/// Whether `a` and `b` are one thing on disk (`sameDir`): the same text, or the same real path.
/// A path that cannot be resolved is not the same one.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// `p` moved from under `source` to under `target` (`rewriteUnder`), for the absolute paths the
/// stores keep: either slash, a trailing one or not, without regard to case (NTFS and APFS), and a
/// sibling whose name only starts like `source` (`.claude-backup`) is not under it. Anything else
/// comes back as it was.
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
    let rel = sp[ss.len()..].trim_start_matches('/').replace('/', std::path::MAIN_SEPARATOR_STR);
    let out: PathBuf = if rel.is_empty() { target.to_owned() } else { target.join(rel) };
    out.to_string_lossy().into_owned()
}

/// Whether `name` is one plain folder name, as Claude Code's kebab-case names are. The names come
/// from a marketplace's metadata: anything else could lead out of the plugins folder. No trailing
/// dot (Windows drops it, so `...` would be `..`); a key without `@` has an empty marketplace and
/// is skipped.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with('.')
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// `src` copied into `dst`, folders and files; a link is left out, never followed.
fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        fs::copy(src, dst)?;
    }
    Ok(())
}

/// Every plugin of `source` (a Claude config folder) that `target` lacks, copied in with its
/// marketplace, cache and data, and its enabled flag where the target has none.
pub fn copy_system_plugins_into(source: &Path, target: &Path) -> io::Result<CopyResult> {
    let src_plugins = source.join("plugins");
    if !src_plugins.exists() || same_path(source, target) {
        return Ok(CopyResult::default());
    }

    // Everything read before anything is written.
    let src_mkts = read_lenient(&src_plugins.join("known_marketplaces.json"));
    let src_inst = read_lenient(&src_plugins.join("installed_plugins.json"));
    let src_enabled = read_settings(source)
        .ok()
        .and_then(|s| s.get("enabledPlugins").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    let tgt_plugins = target.join("plugins");
    let tgt_mkts_path = tgt_plugins.join("known_marketplaces.json");
    let tgt_inst_path = tgt_plugins.join("installed_plugins.json");
    let mut tgt_mkts = read_object(&tgt_mkts_path)?;
    let mut tgt_inst = read_object(&tgt_inst_path)?;
    if !tgt_inst_path.exists() {
        let version = src_inst.get("version").cloned().unwrap_or(Value::from(2));
        tgt_inst.insert("version".into(), version);
    }
    // Only the gate here: the copies take seconds, so the settings are read again for the write.
    read_settings(target)?;
    let mut tgt_installed = match tgt_inst.get("plugins") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };

    fs::create_dir_all(&tgt_plugins)?;

    // Marketplaces: each one the target lacks, its folder and its entry, the path moved.
    let mut mkts_changed = false;
    for (name, entry) in &src_mkts {
        if tgt_mkts.contains_key(name) || !plain(name) {
            continue;
        }
        let repo = src_plugins.join("marketplaces").join(name);
        if repo.exists() {
            copy_tree(&repo, &tgt_plugins.join("marketplaces").join(name))?;
        }
        let mut entry = entry.as_object().cloned().unwrap_or_default();
        if let Some(at) = entry.get("installLocation").and_then(Value::as_str) {
            let moved = rewrite_under(at, source, target);
            entry.insert("installLocation".into(), moved.into());
        }
        tgt_mkts.insert(name.clone(), Value::Object(entry));
        mkts_changed = true;
    }
    if mkts_changed {
        write_json(&tgt_mkts_path, &tgt_mkts)?;
    }

    // Installed plugins: each one missing, its cache and data trees and its record.
    let mut result = CopyResult::default();
    let src_installed = src_inst.get("plugins").and_then(Value::as_object);
    for (key, entries) in src_installed.into_iter().flatten() {
        if tgt_installed.contains_key(key) {
            result.skipped += 1;
            continue;
        }
        // "<plugin>@<marketplace>".
        let (plugin, marketplace) = key.rsplit_once('@').unwrap_or((key.as_str(), ""));
        let cache = src_plugins.join("cache").join(marketplace).join(plugin);
        // A linked cache would not be copied: its record would name nothing.
        let linked = || fs::symlink_metadata(&cache).is_ok_and(|m| m.file_type().is_symlink());
        if !plain(plugin) || !plain(marketplace) || linked() {
            continue;
        }
        if cache.exists() {
            copy_tree(&cache, &tgt_plugins.join("cache").join(marketplace).join(plugin))?;
        }
        let data_name = format!("{plugin}-{marketplace}");
        let data = src_plugins.join("data").join(&data_name);
        if data.exists() {
            copy_tree(&data, &tgt_plugins.join("data").join(&data_name))?;
        }
        let moved = entries.as_array().into_iter().flatten().map(|e| {
            let mut e = e.as_object().cloned().unwrap_or_default();
            if let Some(at) = e.get("installPath").and_then(Value::as_str) {
                let at = rewrite_under(at, source, target);
                e.insert("installPath".into(), at.into());
            }
            Value::Object(e)
        });
        tgt_installed.insert(key.clone(), Value::Array(moved.collect()));
        result.copied += 1;
    }
    if result.copied > 0 {
        tgt_inst.insert("plugins".into(), Value::Object(tgt_installed));
        write_json(&tgt_inst_path, &tgt_inst)?;
    }

    // Enabled flags: added where the target has none, never one flipped. Read now: Claude Code
    // in a pane of the account may have saved the file while the trees were copied.
    let mut tgt_settings = read_settings(target)?;
    let mut enabled = match tgt_settings.get("enabledPlugins") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let mut enabled_changed = false;
    for (key, on) in src_enabled {
        if !enabled.contains_key(&key) {
            enabled.insert(key, on);
            enabled_changed = true;
        }
    }
    if enabled_changed {
        tgt_settings.insert("enabledPlugins".into(), Value::Object(enabled));
        write_settings(target, &tgt_settings)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, v: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_string(v).unwrap()).unwrap();
    }

    fn read(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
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
    fn missing_plugins_are_merged_in_and_the_targets_own_kept() {
        let (src, tgt) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (s, t) = (src.path(), tgt.path());
        let sp = s.join("plugins");
        write(
            &sp.join("known_marketplaces.json"),
            &json!({"m": {"installLocation": s.join("plugins/marketplaces/m")}}),
        );
        fs::create_dir_all(sp.join("marketplaces/m")).unwrap();
        fs::write(sp.join("marketplaces/m/README"), "repo").unwrap();
        write(
            &sp.join("installed_plugins.json"),
            &json!({"version": 2, "plugins": {
                "a@m": [{"installPath": s.join("plugins/cache/m/a")}],
                "b@m": [{"installPath": s.join("plugins/cache/m/b")}],
            }}),
        );
        fs::create_dir_all(sp.join("cache/m/a")).unwrap();
        fs::write(sp.join("cache/m/a/plugin.json"), "{}").unwrap();
        fs::create_dir_all(sp.join("data/a-m")).unwrap();
        fs::write(sp.join("data/a-m/state"), "1").unwrap();
        write(&s.join("settings.json"), &json!({"enabledPlugins": {"a@m": true, "b@m": true}}));
        // The target has b@m already, disabled, and a hook of its own.
        write(
            &t.join("plugins/installed_plugins.json"),
            &json!({"version": 2, "plugins": {"b@m": [{"installPath": "own"}]}}),
        );
        write(
            &t.join("settings.json"),
            &json!({"enabledPlugins": {"b@m": false}, "hooks": {"Stop": []}}),
        );

        let r = copy_system_plugins_into(s, t).unwrap();
        assert_eq!(r, CopyResult { copied: 1, skipped: 1 });
        let tp = t.join("plugins");
        assert_eq!(fs::read_to_string(tp.join("cache/m/a/plugin.json")).unwrap(), "{}");
        assert_eq!(fs::read_to_string(tp.join("data/a-m/state")).unwrap(), "1");
        assert_eq!(fs::read_to_string(tp.join("marketplaces/m/README")).unwrap(), "repo");
        let inst = read(&tp.join("installed_plugins.json"));
        assert_eq!(inst["plugins"]["b@m"][0]["installPath"], "own");
        let a = inst["plugins"]["a@m"][0]["installPath"].as_str().unwrap().replace('\\', "/");
        assert!(
            a.ends_with("plugins/cache/m/a")
                && a.starts_with(&t.to_string_lossy().replace('\\', "/"))
        );
        let mkts = read(&tp.join("known_marketplaces.json"));
        let loc = mkts["m"]["installLocation"].as_str().unwrap().replace('\\', "/");
        assert!(loc.starts_with(&t.to_string_lossy().replace('\\', "/")));
        let settings = read(&t.join("settings.json"));
        assert_eq!(settings["enabledPlugins"], json!({"b@m": false, "a@m": true}));
        assert_eq!(settings["hooks"], json!({"Stop": []}), "the target's hooks went");
        // Again: nothing more to copy.
        assert_eq!(copy_system_plugins_into(s, t).unwrap(), CopyResult { copied: 0, skipped: 2 });
    }

    #[test]
    fn a_name_that_is_no_plain_folder_name_is_left_out() {
        let (src, tgt) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (s, t) = (src.path(), tgt.path());
        let sp = s.join("plugins");
        write(&sp.join("known_marketplaces.json"), &json!({"../../out": {}, "...": {}, "m": {}}));
        fs::create_dir_all(s.join("out")).unwrap();
        let bad = ["evil@../..", "..@m", "a.@m", "a\\b@m", "nomarket"];
        let mut plugins: Map<String, Value> =
            bad.iter().map(|k| (k.to_string(), json!([{}]))).collect();
        plugins.insert("a@m".into(), json!([{}]));
        write(&sp.join("installed_plugins.json"), &json!({ "plugins": plugins }));
        fs::create_dir_all(s.join("evil")).unwrap();
        let r = copy_system_plugins_into(s, t).unwrap();
        assert_eq!(r, CopyResult { copied: 1, skipped: 0 });
        assert!(!t.join("out").exists() && !t.join("evil").exists());
        let inst = read(&t.join("plugins/installed_plugins.json"));
        assert_eq!(inst["plugins"], json!({"a@m": [{}]}));
        assert_eq!(read(&t.join("plugins/known_marketplaces.json")), json!({"m": {}}));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_cache_is_not_recorded_as_copied() {
        let (src, tgt) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (s, t) = (src.path(), tgt.path());
        write(&s.join("plugins/installed_plugins.json"), &json!({"plugins": {"a@m": [{}]}}));
        fs::create_dir_all(s.join("elsewhere")).unwrap();
        fs::create_dir_all(s.join("plugins/cache/m")).unwrap();
        std::os::unix::fs::symlink(s.join("elsewhere"), s.join("plugins/cache/m/a")).unwrap();
        assert_eq!(copy_system_plugins_into(s, t).unwrap(), CopyResult::default());
    }

    #[test]
    fn a_target_store_that_does_not_parse_stops_everything() {
        let (src, tgt) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (s, t) = (src.path(), tgt.path());
        write(&s.join("plugins/installed_plugins.json"), &json!({"plugins": {"a@m": [{}]}}));
        fs::create_dir_all(t.join("plugins")).unwrap();
        fs::write(t.join("plugins/installed_plugins.json"), "{ torn").unwrap();
        write(&s.join("plugins/known_marketplaces.json"), &json!({"m": {}}));
        assert!(copy_system_plugins_into(s, t).is_err());
        assert_eq!(fs::read_to_string(t.join("plugins/installed_plugins.json")).unwrap(), "{ torn");
        assert!(!t.join("plugins/known_marketplaces.json").exists(), "a write before the check");
    }

    #[test]
    fn nothing_to_copy_without_plugins_or_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            copy_system_plugins_into(empty.path(), dir.path()).unwrap(),
            CopyResult::default()
        );
        write(
            &dir.path().join("plugins/installed_plugins.json"),
            &json!({"plugins": {"a@m": [{}]}}),
        );
        assert_eq!(
            copy_system_plugins_into(dir.path(), dir.path()).unwrap(),
            CopyResult::default()
        );
    }
}
