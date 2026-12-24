//! The workspace wizard's folder field (Electron's `src/shared/folder-input.ts` at 1d9af70f, #812):
//! what the user typed or pasted, as ONE absolute candidate path. Pure string work: whether that
//! folder exists is asked afterwards. A plain path or a shell-style `cd <target>`; a relative target
//! resolves against the CURRENT folder, the way a shell would.

/// The folder `raw` names, or `None` when there is nothing to resolve (empty input, a half-typed
/// `\\server`, or a relative target with no absolute folder to resolve it against).
pub fn resolve_folder_input(raw: &str, current: &str, home: &str, windows: bool) -> Option<String> {
    let mut s = raw.trim().to_string();
    if let Some(rest) = strip_cd(&s) {
        let mut rest = rest.trim();
        if windows {
            rest = strip_slash_d(rest);
        }
        // A bare `cd` goes home, as in pwsh and POSIX shells.
        s = if rest.is_empty() { "~".to_string() } else { rest.to_string() };
    }
    // Windows' "Copy as path" wraps the path in quotes.
    let s = unquote(&s);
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
            // `\x` or `/` on Windows is the root of the CURRENT drive (or share), as in cmd.exe.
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

/// Where the cd line's suggestions come from: `dir`, the folder whose subfolders can complete what
/// is typed; `lead`, the typed text up to the half-typed name, verbatim (every suggestion is `lead`
/// + a name); `prefix`, the half-typed name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdBase {
    pub dir: String,
    pub lead: String,
    pub prefix: String,
}

/// The cd line's [`CdBase`], or `None` for nothing to list. Never a network share on Windows
/// (#818): the line lists on every keystroke, and a pasted `\\host\share` (any pane can set the
/// clipboard through OSC 52) would make Windows connect to that host, offering the user's NTLM
/// hash, before Enter.
pub fn cd_completion_base(raw: &str, current: &str, home: &str, windows: bool) -> Option<CdBase> {
    let back = if windows { raw.rfind('\\') } else { None };
    let (lead, from) = match raw.rfind('/').max(back) {
        Some(cut) => (&raw[..=cut], &raw[..=cut]),
        None => (cd_lead(raw), "."),
    };
    let dir = resolve_folder_input(from, current, home, windows)?;
    if windows && dir.starts_with("\\\\") {
        return None;
    }
    let prefix = raw[lead.len()..].to_string();
    Some(CdBase { dir, lead: lead.to_string(), prefix })
}

/// Subfolder names as the cd line's suggestions: none until a letter is typed, then the names that
/// start with it ignoring case, alphabetical, at most `limit`. A dot-folder only matches a typed dot.
pub fn cd_suggestions(prefix: &str, names: &[String], limit: usize) -> Vec<String> {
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

/// How many suggestions the cd line shows.
pub const CD_SUGGESTIONS: usize = 8;

/// `cd x`, and the space-less `cd..` / `cd\` / `cd~` cmd.exe takes: what follows the `cd`. A
/// folder named `cdrom` is no cd.
fn strip_cd(s: &str) -> Option<&str> {
    if !s.get(..2)?.eq_ignore_ascii_case("cd") {
        return None;
    }
    let rest = &s[2..];
    match rest.chars().next() {
        None | Some('.' | '\\' | '/' | '~') => Some(rest),
        Some(c) if c.is_whitespace() => Some(rest.trim_start()),
        _ => None,
    }
}

/// cmd.exe's drive-switching `cd /d D:\x`: the `/d` dropped.
fn strip_slash_d(s: &str) -> &str {
    match s.get(..2) {
        Some(head) if head.eq_ignore_ascii_case("/d") => {
            let rest = &s[2..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                rest.trim_start()
            } else {
                s
            }
        }
        _ => s,
    }
}

/// The leading blanks and an optional `cd ` of a cd line without a separator.
fn cd_lead(raw: &str) -> &str {
    let blanks = raw.len() - raw.trim_start().len();
    let rest = &raw[blanks..];
    let cd = rest.get(..2).is_some_and(|h| h.eq_ignore_ascii_case("cd"))
        && rest[2..].starts_with(char::is_whitespace);
    if !cd {
        return &raw[..blanks];
    }
    let after = &rest[2..];
    let spaces = after.len() - after.trim_start().len();
    &raw[..blanks + 2 + spaces]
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

    fn base(dir: &str, lead: &str, prefix: &str) -> Option<CdBase> {
        Some(CdBase { dir: dir.into(), lead: lead.into(), prefix: prefix.into() })
    }

    #[test]
    fn windows_paths_cd_and_quotes() {
        let cases = [
            ("D:\\Projects\\app", "D:\\Projects\\app"),
            ("d:/Projects/app/", "D:\\Projects\\app"),
            ("\"C:\\My Folder\\x\"", "C:\\My Folder\\x"),
            ("  \"C:\\x\"  \r\n", "C:\\x"),
            ("cd ..", "C:\\Users\\me"),
            ("cd..", "C:\\Users\\me"),
            ("CD ..\\..", "C:\\Users"),
            ("cd /", "C:\\"),
            ("cd \\", "C:\\"),
            ("cd ~", HOME),
            ("cd", HOME),
            ("cd ~\\Desktop", "C:\\Users\\me\\Desktop"),
            ("~/Desktop", "C:\\Users\\me\\Desktop"),
            ("cd src", "C:\\Users\\me\\code\\src"),
            ("cd \"My Folder\"", "C:\\Users\\me\\code\\My Folder"),
            ("src\\lib", "C:\\Users\\me\\code\\src\\lib"),
            (".\\a\\.\\b\\..\\c", "C:\\Users\\me\\code\\a\\c"),
            ("cdrom", "C:\\Users\\me\\code\\cdrom"),
            ("cd D:\\x", "D:\\x"),
            ("cd /d D:\\x", "D:\\x"),
            ("cd E:", "E:\\"),
            ("cd /d", HOME),
            ("\\\\srv\\share\\a\\..", "\\\\srv\\share\\"),
        ];
        for (raw, want) in cases {
            assert_eq!(w(raw).as_deref(), Some(want), "{raw:?}");
        }
        assert_eq!(resolve_folder_input("cd ..", "C:\\", HOME, true).as_deref(), Some("C:\\"));
        let d = resolve_folder_input("cd \\Windows", "D:\\x", HOME, true);
        assert_eq!(d.as_deref(), Some("D:\\Windows"));
        let share = "\\\\srv\\share";
        let up = resolve_folder_input("cd ..", share, HOME, true);
        assert_eq!(up.as_deref(), Some("\\\\srv\\share\\"));
        for nothing in ["\\\\srv", "\\\\srv\\", "cd //srv", "", "   ", "\"\""] {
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
        assert_eq!(r("cd ..", cur).as_deref(), Some("/Users/me"));
        assert_eq!(r("cd..", cur).as_deref(), Some("/Users/me"));
        assert_eq!(r("cd ..", "/").as_deref(), Some("/"));
        assert_eq!(r("cd ~/Desktop", cur).as_deref(), Some("/Users/me/Desktop"));
        assert_eq!(r("cd src/lib", cur).as_deref(), Some("/Users/me/code/src/lib"));
        assert_eq!(r("cd 'My Folder'", cur).as_deref(), Some("/Users/me/code/My Folder"));
        assert_eq!(r("a\\b", cur).as_deref(), Some("/Users/me/code/a\\b"));
    }

    #[test]
    fn completion_base_and_suggestions() {
        let c = |raw: &str| cd_completion_base(raw, CUR, HOME, true);
        assert_eq!(c("cd Des"), base(CUR, "cd ", "Des"));
        assert_eq!(c("cd "), base(CUR, "cd ", ""));
        assert_eq!(c("Des"), base(CUR, "", "Des"));
        assert_eq!(c("cd src\\li"), base("C:\\Users\\me\\code\\src", "cd src\\", "li"));
        assert_eq!(c("cd ../Pro"), base(HOME, "cd ../", "Pro"));
        assert_eq!(c("cd ~/De"), base(HOME, "cd ~/", "De"));
        assert_eq!(c("cd D:\\"), base("D:\\", "cd D:\\", ""));
        for share in ["cd \\\\srv\\", "cd \\\\srv\\share\\", "cd //srv/share/x"] {
            assert_eq!(c(share), None, "{share}");
        }
        assert_eq!(cd_completion_base("cd sr", "\\\\srv\\share", HOME, true), None);
        assert_eq!(cd_completion_base("cd Des", "", HOME, true), None);
        let posix = cd_completion_base("cd //srv/share/x", "/u/me", "/u/me", false);
        assert_eq!(posix, base("/srv/share", "cd //srv/share/", "x"));
        let names: Vec<String> = ["Documents", "Desktop", "downloads", ".git", ".claude", "src"]
            .map(String::from)
            .to_vec();
        assert!(cd_suggestions("", &names, 8).is_empty());
        assert_eq!(cd_suggestions("d", &names, 8), ["Desktop", "Documents", "downloads"]);
        assert_eq!(cd_suggestions(".", &names, 8), [".claude", ".git"]);
        let many: Vec<String> = (0..80).map(|i| format!("d{i:02}")).collect();
        assert_eq!(cd_suggestions("d", &many, 3), ["d00", "d01", "d02"]);
    }
}
