//! A mod's `mod.json` (#941): its name, the module it starts with and what it needs beyond
//! drawing and reading the agents' states. A need the card could not show refuses the whole mod:
//! a right is never guessed.

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::{Map, Value};

/// `mod.json` larger than this refuses the mod.
pub const MAX_MANIFEST: usize = 64 * 1024;
/// The longest name, in characters.
pub const MAX_NAME: usize = 80;

/// Where this device keeps what no mod may touch, and the home folder `~/` means.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub home: PathBuf,
    /// The data folder, Electron's folder and `~/.manifold`: a `files` folder that is, holds or
    /// lies in one of them is refused.
    pub refused: Vec<PathBuf>,
}

/// A host a mod may reach: a name (an IPv6 address in brackets) and a port, `None` for the
/// scheme's default one only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub port: Option<u16>,
}

/// What a mod needs, as its `mod.json` says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub network: Vec<Host>,
    /// Each a program and the start of its arguments.
    pub commands: Vec<Vec<String>>,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
}

/// A mod's `mod.json`, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    /// The module it starts with, a `/` path inside its folder.
    pub main: String,
    pub needs: Needs,
    /// The mod this one is a copy of (Duplicate writes it), when that names a mod's id.
    pub from: Option<String>,
}

impl Host {
    /// `github.com`, `localhost:3000`, `[::1]:8080`.
    pub fn parse(text: &str) -> Result<Host, String> {
        let bad = || format!("\"{text}\" is not a host");
        let lower = text.trim().to_ascii_lowercase();
        let (name, port) = if let Some(rest) = lower.strip_prefix('[') {
            let (inside, after) = rest.split_once(']').ok_or_else(bad)?;
            if inside.is_empty() || !inside.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
                return Err(bad());
            }
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':').ok_or_else(bad)?),
            };
            (format!("[{inside}]"), port)
        } else {
            let (name, port) = match lower.split_once(':') {
                Some((name, port)) => (name.to_owned(), Some(port)),
                None => (lower.clone(), None),
            };
            let label_ok = |l: &str| {
                !l.is_empty()
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            };
            if name.len() > 253 || !name.split('.').all(label_ok) {
                return Err(bad());
            }
            (name, port)
        };
        let port = match port {
            None => None,
            Some(p) => Some(p.parse::<u16>().ok().filter(|&p| p > 0).ok_or_else(bad)?),
        };
        Ok(Host { name, port })
    }

    /// As the card shows it.
    pub fn shown(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.name),
            None => self.name.clone(),
        }
    }
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.network.is_empty()
            && self.commands.is_empty()
            && self.read.is_empty()
            && self.write.is_empty()
    }

    /// One line per need, as the card shows them (never cut).
    pub fn lines(&self, places: &Places) -> Vec<String> {
        let mut lines: Vec<String> =
            self.network.iter().map(|h| format!("Network: {}", h.shown())).collect();
        lines.extend(self.commands.iter().map(|c| format!("Command: {} \u{2026}", c.join(" "))));
        lines.extend(self.read.iter().map(|p| format!("Read: {}", shown_path(p, places))));
        lines.extend(self.write.iter().map(|p| format!("Write: {}", shown_path(p, places))));
        lines
    }

    /// The needs as one stable text, for what a grant is sealed over.
    pub fn canonical(&self) -> String {
        let paths = |ps: &[PathBuf]| -> Vec<String> {
            ps.iter().map(|p| p.to_string_lossy().into_owned()).collect()
        };
        serde_json::json!({
            "network": self.network.iter().map(Host::shown).collect::<Vec<_>>(),
            "commands": self.commands,
            "read": paths(&self.read),
            "write": paths(&self.write),
        })
        .to_string()
    }
}

/// A path as the card shows it: under the home folder as `~/…`.
pub fn shown_path(path: &Path, places: &Places) -> String {
    match path.strip_prefix(&places.home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// Reads `mod.json` of mod `id`: the manifest and a warning per key it does not know.
pub fn parse(id: &str, text: &str, places: &Places) -> Result<(Manifest, Vec<String>), String> {
    if text.len() > MAX_MANIFEST {
        return Err("mod.json is larger than 64 KB".into());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("mod.json:{}: {e}", e.line()))?;
    let Value::Object(top) = value else { return Err("mod.json is not an object".into()) };
    let mut warnings = Vec::new();
    for key in top.keys().filter(|k| !["name", "main", "needs", "from"].contains(&k.as_str())) {
        warnings.push(format!("mod.json: \"{key}\" is not a key Manifold knows"));
    }
    let name = match top.get("name") {
        None => id.to_owned(),
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        Some(_) => return Err("mod.json: \"name\" is not text".into()),
    };
    if name.chars().count() > MAX_NAME || !plain(&name) {
        return Err(format!("mod.json: \"name\" is not one plain line of {MAX_NAME} characters"));
    }
    let main = match top.get("main") {
        None => "main.js".to_owned(),
        Some(Value::String(s)) => inside_path(s).ok_or_else(|| {
            format!("mod.json: \"main\" ({s}) is not a path inside the mod's folder")
        })?,
        Some(_) => return Err("mod.json: \"main\" is not text".into()),
    };
    let needs = match top.get("needs") {
        None => Needs::default(),
        Some(Value::Object(needs)) => parse_needs(needs, places)?,
        Some(_) => return Err("mod.json: \"needs\" is not an object".into()),
    };
    let from = top.get("from").and_then(Value::as_str).filter(|f| crate::folder::is_id(f));
    Ok((Manifest { name, main, needs, from: from.map(str::to_owned) }, warnings))
}

fn parse_needs(needs: &Map<String, Value>, places: &Places) -> Result<Needs, String> {
    let mut out = Needs::default();
    for (key, value) in needs {
        match key.as_str() {
            "network" => {
                for host in texts(value, "needs.network")? {
                    let host =
                        Host::parse(host).map_err(|e| format!("mod.json: needs.network: {e}"))?;
                    if !out.network.contains(&host) {
                        out.network.push(host);
                    }
                }
            }
            "commands" => {
                for line in texts(value, "needs.commands")? {
                    let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
                    let program_ok = words.first().is_some_and(|p| {
                        !(p.contains('/') || p.contains('\\')) || Path::new(p).is_absolute()
                    });
                    if !program_ok {
                        return Err(format!(
                            "mod.json: needs.commands: \"{line}\" does not start with a program"
                        ));
                    }
                    out.commands.push(words);
                }
            }
            "files" => {
                let Value::Object(files) = value else {
                    return Err("mod.json: needs.files is not an object".into());
                };
                for (kind, list) in files {
                    let into = match kind.as_str() {
                        "read" => &mut out.read,
                        "write" => &mut out.write,
                        other => {
                            return Err(format!("mod.json: needs.files.{other} is not a need"));
                        }
                    };
                    for folder in texts(list, &format!("needs.files.{kind}"))? {
                        let path = folder_path(folder, places)
                            .map_err(|e| format!("mod.json: needs.files.{kind}: {e}"))?;
                        into.push(path);
                    }
                }
            }
            other => return Err(format!("mod.json: needs.{other} is not a need")),
        }
    }
    Ok(out)
}

fn texts<'a>(value: &'a Value, what: &str) -> Result<Vec<&'a str>, String> {
    let Value::Array(items) = value else { return Err(format!("mod.json: {what} is not a list")) };
    items
        .iter()
        .map(|i| match i.as_str() {
            Some(text) if plain(text) => Ok(text),
            Some(_) => Err(format!("mod.json: {what} holds a control or direction character")),
            None => Err(format!("mod.json: {what} holds something not text")),
        })
        .collect()
}

/// Text a card shows as the mod's: no control character, and none that turns or hides text, so
/// it cannot draw a line of its own or pass for Manifold's words.
fn plain(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}')
    })
}

/// A `files` folder: absolute or under `~/`, with `.` and `..` worked out, and none of the
/// refused places.
pub fn folder_path(text: &str, places: &Places) -> Result<PathBuf, String> {
    let path = expand(text, places)
        .ok_or_else(|| format!("\"{text}\" is not an absolute path on this computer"))?;
    if refused(&path, places) {
        return Err(format!("\"{text}\" is a folder of Manifold's or holds one"));
    }
    Ok(path)
}

/// `text` with `~` put in for the home folder and `.` and `..` worked out, if it is absolute.
pub fn expand(text: &str, places: &Places) -> Option<PathBuf> {
    let path = if text == "~" {
        places.home.clone()
    } else if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        places.home.join(rest)
    } else {
        PathBuf::from(text)
    };
    if !path.is_absolute() {
        return None;
    }
    // A drive of this computer only: a share (`\\server\share`) or a device (`\\.\`) is another
    // computer or no folder at all.
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    {
        return None;
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                // `..` above the root stays at the root, as the file system has it.
                if out.parent().is_some() {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

/// Whether `path` is, holds or lies in a refused place, as the file system resolves them (links,
/// case on every platform: a false match only refuses a folder).
pub fn refused(path: &Path, places: &Places) -> bool {
    places.refused.iter().any(|r| {
        manifold_config::paths::is_within(path, r) || manifold_config::paths::is_within(r, path)
    })
}

/// A path inside a mod's folder, as a mod names its files (`/`, no `.` or `..`).
fn inside_path(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.split('/').collect();
    let ok = !text.is_empty()
        && !text.contains('\\')
        && !text.contains(':')
        && parts.iter().all(|p| !p.is_empty() && *p != "." && *p != "..");
    ok.then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> (tempfile::TempDir, Places) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let places = Places { home, refused: vec![data] };
        (dir, places)
    }

    fn read(text: &str) -> Result<(Manifest, Vec<String>), String> {
        let (_dir, places) = places();
        parse("ci-status", text, &places)
    }

    #[test]
    fn name_and_main_default_to_the_id_and_main_js() {
        let (m, warnings) = read("{}").unwrap();
        assert_eq!((m.name.as_str(), m.main.as_str()), ("ci-status", "main.js"));
        assert!(m.needs.is_empty() && warnings.is_empty());
    }

    #[test]
    fn an_unknown_key_in_needs_refuses_the_mod() {
        assert!(read(r#"{"needs": {"clipboard": true}}"#).unwrap_err().contains("needs.clipboard"));
        let files = r#"{"needs": {"files": {"execute": ["~/x"]}}}"#;
        assert!(read(files).unwrap_err().contains("needs.files.execute"));
    }

    #[test]
    fn an_unknown_top_level_key_is_a_warning() {
        let (_, warnings) = read(r#"{"version": "1.0"}"#).unwrap();
        assert_eq!(warnings, ["mod.json: \"version\" is not a key Manifold knows"]);
    }

    #[test]
    fn a_file_over_64_kb_is_refused() {
        let big = format!(r#"{{"name": "{}"}}"#, "x".repeat(MAX_MANIFEST));
        assert_eq!(read(&big).unwrap_err(), "mod.json is larger than 64 KB");
    }

    #[test]
    fn a_wildcard_host_is_refused() {
        assert!(read(r#"{"needs": {"network": ["*.github.com"]}}"#).is_err());
        assert!(read(r#"{"needs": {"network": ["https://github.com"]}}"#).is_err());
        let (m, _) = read(r#"{"needs": {"network": ["GitHub.com", "[::1]:8080"]}}"#).unwrap();
        let shown: Vec<String> = m.needs.network.iter().map(Host::shown).collect();
        assert_eq!(shown, ["github.com", "[::1]:8080"]);
    }

    #[test]
    fn a_files_folder_in_the_data_folder_is_refused() {
        assert!(read(r#"{"needs": {"files": {"read": ["~/data/x"]}}}"#).is_err());
        // One that holds it, too: the home folder holds the data folder here.
        assert!(read(r#"{"needs": {"files": {"write": ["~"]}}}"#).is_err());
        assert!(read(r#"{"needs": {"files": {"read": ["~/notes"]}}}"#).is_ok());
        assert!(read(r#"{"needs": {"files": {"read": ["notes"]}}}"#).is_err());
    }

    #[test]
    fn main_outside_the_folder_is_refused() {
        for main in ["../x.js", "/x.js", "C:/x.js", "a/./b.js", "a\\b.js", ""] {
            let text = serde_json::json!({ "main": main }).to_string();
            assert!(read(&text).is_err(), "{main}");
        }
        assert_eq!(read(r#"{"main": "src/start.js"}"#).unwrap().0.main, "src/start.js");
    }

    #[test]
    fn needs_lines_show_home_as_tilde_and_commands_with_an_ellipsis() {
        let (_dir, places) = places();
        let text = r#"{"needs": {"network": ["github.com"], "commands": ["gh  run list"],
            "files": {"read": ["~/notes"], "write": ["~/notes/out"]}}}"#;
        let (m, _) = parse("ci-status", text, &places).unwrap();
        assert_eq!(
            m.needs.lines(&places),
            [
                "Network: github.com",
                "Command: gh run list \u{2026}",
                "Read: ~/notes",
                "Write: ~/notes/out"
            ]
        );
    }

    /// What a card shows as the mod's own: one plain line, never one that draws a line of its
    /// own or turns text around.
    #[test]
    fn a_name_or_need_that_is_not_plain_text_is_refused() {
        let long = "x".repeat(MAX_NAME + 1);
        for name in ["Clock\nNeeds: nothing", "Clock\u{202e}kcolc", "Clock\u{200b}", &long] {
            let text = serde_json::json!({ "name": name }).to_string();
            assert!(read(&text).is_err(), "{name:?}");
        }
        let text = serde_json::json!({ "needs": { "commands": ["gh\u{202e} run list"] } });
        let refused = read(&text.to_string()).unwrap_err();
        assert!(refused.contains("control or direction character"), "{refused}");
        // A joined emoji (U+200D between its parts) is plain.
        let (m, _) = read("{ \"name\": \"Clock ⏰ — 👩\u{200d}💻\" }").unwrap();
        assert_eq!(m.name, "Clock ⏰ — 👩\u{200d}💻");
    }
}
