//! A folder field: what the user typed or pasted, as ONE absolute candidate path, and the folders
//! that complete it. Pure string work: whether that folder exists is asked afterwards. A relative
//! path resolves against the current folder.

/// The folder `raw` names, or `None` when there is nothing to resolve (empty input, a half-typed
/// `\\server`, or a relative target with no absolute folder to resolve it against).
pub fn resolve_folder_input(raw: &str, current: &str, home: &str, windows: bool) -> Option<String> {
    // Windows' "Copy as path" wraps the path in quotes.
    let s = unquote(raw.trim());
    if s.is_empty() {
        return None;
    }
    let is_sep = |c: char| c == '/' || (windows && c == '\\');
    let s = match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(is_sep) => format!("{home}{rest}"),
        _ => s.to_string(),
    };
    // A half-typed `\\server` (no share yet) is no folder: it would come out as a plausible but
    // wrong `C:\server`.
    if windows && two_seps(&s) && unc(&s).is_none() {
        return None;
    }
    let target = match split_absolute(&s, windows) {
        Some(t) => t,
        None => {
            let base = split_absolute(current, windows)?;
            // `\x` or `/` on Windows is the root of the CURRENT drive (or share).
            let parts = if windows && s.starts_with(is_sep) {
                split_parts(&s, windows)
            } else {
                base.parts.into_iter().chain(split_parts(&s, windows)).collect()
            };
            AbsPath { root: base.root, parts }
        }
    };
    let mut parts: Vec<String> = Vec::new();
    for p in target.parts {
        match p.as_str() {
            "." => {}
            // `..` at the root stays at the root.
            ".." => {
                parts.pop();
            }
            _ => parts.push(p),
        }
    }
    Some(target.root + &parts.join(if windows { "\\" } else { "/" }))
}

/// Where a folder field's suggestions come from: `dir`, the folder whose subfolders can complete what
/// is typed; `lead`, the typed text up to the half-typed name, verbatim (every suggestion is `lead`
/// + a name); `prefix`, the half-typed name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub dir: String,
    pub lead: String,
    pub prefix: String,
}

/// The [`Completion`] of what is typed, or `None` for nothing to list. Never a network share on
/// Windows (#818): the field lists on every keystroke, and a pasted `\\host\share` (any pane can set
/// the clipboard through OSC 52) would make Windows connect to that host, offering the user's NTLM
/// hash, before Enter.
pub fn completion(raw: &str, current: &str, home: &str, windows: bool) -> Option<Completion> {
    let back = if windows { raw.rfind('\\') } else { None };
    let (lead, from) = match raw.rfind('/').max(back) {
        Some(cut) => (&raw[..=cut], &raw[..=cut]),
        None => (&raw[..raw.len() - raw.trim_start().len()], "."),
    };
    let dir = resolve_folder_input(from, current, home, windows)?;
    if windows && dir.starts_with("\\\\") {
        return None;
    }
    let prefix = raw[lead.len()..].to_string();
    Some(Completion { dir, lead: lead.to_string(), prefix })
}

/// The names that begin with `prefix` ignoring case, alphabetical, at most `limit`; none without a
/// letter. A dot-folder only matches a typed dot.
pub fn completing(prefix: &str, names: &[String], limit: usize) -> Vec<String> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let p = prefix.to_lowercase();
    let mut out: Vec<String> =
        names.iter().filter(|n| n.to_lowercase().starts_with(&p)).cloned().collect();
    out.sort_by_key(|n| n.to_lowercase());
    out.truncate(limit);
    out
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    let quoted = b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0];
    let inner = if quoted { &s[1..s.len() - 1] } else { s };
    if quoted && !inner.contains(['\n', '\r']) { inner } else { s }
}

fn two_seps(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/')
}

/// `\\server\share\rest`: server, share and the rest.
fn unc(p: &str) -> Option<(&str, &str, &str)> {
    if !two_seps(p) {
        return None;
    }
    let is_sep = |c: char| c == '\\' || c == '/';
    let rest = &p[2..];
    let end = rest.find(is_sep)?;
    let server = &rest[..end];
    let after = rest[end..].trim_start_matches(is_sep);
    let share_end = after.find(is_sep).unwrap_or(after.len());
    let share = &after[..share_end];
    if server.is_empty() || share.is_empty() {
        return None;
    }
    Some((server, share, &after[share_end..]))
}

struct AbsPath {
    /// Always ends in a separator.
    root: String,
    parts: Vec<String>,
}

fn split_parts(p: &str, windows: bool) -> Vec<String> {
    let is_sep = |c: char| c == '/' || (windows && c == '\\');
    p.split(is_sep).filter(|s| !s.is_empty()).map(Into::into).collect()
}

/// An absolute path's root and segments; `None` for a relative one. A drive-relative `D:foo`
/// reads as `D:\foo`: nothing here tracks a per-drive working directory.
fn split_absolute(p: &str, windows: bool) -> Option<AbsPath> {
    if !windows {
        return p
            .starts_with('/')
            .then(|| AbsPath { root: "/".into(), parts: split_parts(p, false) });
    }
    if let Some((server, share, rest)) = unc(p) {
        return Some(AbsPath {
            root: format!("\\\\{server}\\{share}\\"),
            parts: split_parts(rest, true),
        });
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let root = format!("{}:\\", (b[0] as char).to_ascii_uppercase());
        return Some(AbsPath { root, parts: split_parts(&p[2..], true) });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUR: &str = "C:\\Users\\me\\code";
    const HOME: &str = "C:\\Users\\me";

    fn w(raw: &str) -> Option<String> {
        resolve_folder_input(raw, CUR, HOME, true)
    }

    fn base(dir: &str, lead: &str, prefix: &str) -> Option<Completion> {
        Some(Completion { dir: dir.into(), lead: lead.into(), prefix: prefix.into() })
    }

    #[test]
    fn windows_paths_and_quotes() {
        let cases = [
            ("D:\\Projects\\app", "D:\\Projects\\app"),
            ("d:/Projects/app/", "D:\\Projects\\app"),
            ("\"C:\\My Folder\\x\"", "C:\\My Folder\\x"),
            ("  \"C:\\x\"  \r\n", "C:\\x"),
            ("..", "C:\\Users\\me"),
            ("..\\..", "C:\\Users"),
            ("/", "C:\\"),
            ("\\", "C:\\"),
            ("~", HOME),
            ("~/Desktop", "C:\\Users\\me\\Desktop"),
            ("src", "C:\\Users\\me\\code\\src"),
            ("\"My Folder\"", "C:\\Users\\me\\code\\My Folder"),
            ("src\\lib", "C:\\Users\\me\\code\\src\\lib"),
            (".\\a\\.\\b\\..\\c", "C:\\Users\\me\\code\\a\\c"),
            ("cdrom", "C:\\Users\\me\\code\\cdrom"),
            ("E:", "E:\\"),
            ("\\\\srv\\share\\a\\..", "\\\\srv\\share\\"),
        ];
        for (raw, want) in cases {
            assert_eq!(w(raw).as_deref(), Some(want), "{raw:?}");
        }
        assert_eq!(resolve_folder_input("..", "C:\\", HOME, true).as_deref(), Some("C:\\"));
        let d = resolve_folder_input("\\Windows", "D:\\x", HOME, true);
        assert_eq!(d.as_deref(), Some("D:\\Windows"));
        let share = "\\\\srv\\share";
        let up = resolve_folder_input("..", share, HOME, true);
        assert_eq!(up.as_deref(), Some("\\\\srv\\share\\"));
        for nothing in ["\\\\srv", "\\\\srv\\", "//srv", "", "   ", "\"\""] {
            assert_eq!(w(nothing), None, "{nothing:?}");
        }
        assert_eq!(resolve_folder_input("src", "", HOME, true), None);
        assert_eq!(resolve_folder_input("D:\\x", "", HOME, true).as_deref(), Some("D:\\x"));
    }

    #[test]
    fn posix_paths() {
        let r = |raw: &str, cur: &str| resolve_folder_input(raw, cur, "/Users/me", false);
        let cur = "/Users/me/code";
        assert_eq!(r("/opt//app/", cur).as_deref(), Some("/opt/app"));
        assert_eq!(r("..", cur).as_deref(), Some("/Users/me"));
        assert_eq!(r("..", "/").as_deref(), Some("/"));
        assert_eq!(r("~/Desktop", cur).as_deref(), Some("/Users/me/Desktop"));
        assert_eq!(r("src/lib", cur).as_deref(), Some("/Users/me/code/src/lib"));
        assert_eq!(r("'My Folder'", cur).as_deref(), Some("/Users/me/code/My Folder"));
        assert_eq!(r("a\\b", cur).as_deref(), Some("/Users/me/code/a\\b"));
    }

    #[test]
    fn a_half_typed_path_is_completed_in_its_folder() {
        let c = |raw: &str| completion(raw, CUR, HOME, true);
        assert_eq!(c("Des"), base(CUR, "", "Des"));
        assert_eq!(c(" Des"), base(CUR, " ", "Des"));
        assert_eq!(c("src\\li"), base("C:\\Users\\me\\code\\src", "src\\", "li"));
        assert_eq!(c("../Pro"), base(HOME, "../", "Pro"));
        assert_eq!(c("~/De"), base(HOME, "~/", "De"));
        assert_eq!(c("D:\\"), base("D:\\", "D:\\", ""));
        for share in ["\\\\srv\\", "\\\\srv\\share\\", "//srv/share/x"] {
            assert_eq!(c(share), None, "{share}");
        }
        assert_eq!(completion("sr", "\\\\srv\\share", HOME, true), None);
        assert_eq!(completion("Des", "", HOME, true), None);
        let posix = completion("//srv/share/x", "/u/me", "/u/me", false);
        assert_eq!(posix, base("/srv/share", "//srv/share/", "x"));
        let names: Vec<String> = ["Documents", "Desktop", "downloads", ".git", ".claude", "src"]
            .map(String::from)
            .to_vec();
        assert!(completing("", &names, 8).is_empty());
        assert_eq!(completing("d", &names, 8), ["Desktop", "Documents", "downloads"]);
        assert_eq!(completing(".", &names, 8), [".claude", ".git"]);
        let many: Vec<String> = (0..80).map(|i| format!("d{i:02}")).collect();
        assert_eq!(completing("d", &many, 3), ["d00", "d01", "d02"]);
    }
}
