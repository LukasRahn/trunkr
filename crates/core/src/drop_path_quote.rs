//! A local file's path typed into a pane (Electron #1225, `shared/drop-path-quote.ts`): a file or
//! folder dragged onto it from Explorer or Finder, or a screenshot from the clipboard that was saved
//! as a file. The text has to arrive as exactly ONE argument of whatever the pane runs, so it is
//! quoted for that shell here, or refused.
//!
//! THE RULE: refuse, never repair. A path this module cannot spell safely for the pane's shell is
//! not pasted at all, and the pane says so in a toast. Escaping a character whose meaning we are
//! not certain of would turn "nothing happened" into "the shell ran something else", and the second
//! one cannot be taken back. Nothing here ever presses Enter: the result is one line with a
//! trailing space, so the user still decides what happens to it.
//!
//! WHICH shell is decided from the binary the pane's pty really runs ([`paste_target_for`]), never
//! from what the pane was asked to run.

/// How the pane's shell reads a quoted word. `Wsl` is a Windows pane running wsl.exe: the path is
/// mapped to the distro's view first. `UnixOther` is a macOS/Linux shell we do not know by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteShell {
    PowerShell,
    Cmd,
    Posix,
    Fish,
    Wsl,
    UnixOther,
}

/// What a pane runs, as far as a LOCAL path is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteTarget {
    Shell(PasteShell),
    /// The pane's session runs on another machine (ssh): a local path means nothing there.
    Remote,
    /// A binary we do not know how to quote for.
    Unknown,
}

/// Why nothing was pasted. Each is one short toast ([`PathPasteRefusal::text`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPasteRefusal {
    /// No live shell behind the pane (exited, or not started).
    NoPane,
    /// No path, or one that is empty (a "file" with no place on disk: a zip entry, a browser image).
    Empty,
    /// More than [`MAX_PASTE_PATHS`] at once.
    TooMany,
    /// A character this shell cannot be given safely.
    Unsupported,
    Remote,
    UnknownShell,
    /// A Windows path the pane's WSL distro has no name for.
    NoWslPath,
}

impl PathPasteRefusal {
    /// The toast (Electron's `PASTE_REFUSAL_TEXT`): a few words.
    pub fn text(self) -> &'static str {
        match self {
            PathPasteRefusal::NoPane => "This pane has no live shell yet",
            PathPasteRefusal::Empty => "Not a file on disk",
            PathPasteRefusal::TooMany => "Too many files",
            PathPasteRefusal::Unsupported => "Path has unsupported characters",
            PathPasteRefusal::Remote => "Not on a remote pane",
            PathPasteRefusal::UnknownShell => "Unknown shell, nothing pasted",
            PathPasteRefusal::NoWslPath => "Not reachable from WSL",
        }
    }
}

/// More files than this in one drop is refused, not truncated: half a selection reads as all of it.
pub const MAX_PASTE_PATHS: usize = 256;
/// The longest path Windows itself can name (32,767 UTF-16 units). Longer is not a real path.
pub const MAX_PASTE_PATH_LENGTH: usize = 32_767;

/// Shells that read '…' exactly like POSIX sh does. Anything else on macOS/Linux is `UnixOther`.
const POSIX_SHELLS: [&str; 8] = ["sh", "bash", "zsh", "dash", "ksh", "mksh", "ash", "yash"];

/// The pane's shell, from the binary its pty runs (`pasteTargetFor`).
///
/// Only the binary's NAME is read: `pwsh.exe` and `/opt/homebrew/bin/fish` say all there is to
/// say. `ssh` is the one remote session the app starts itself. What it cannot see: a LOCAL shell
/// in which the user typed `ssh host` by hand; that pane still gets local paths, the same as
/// typing one would.
///
/// On Windows only the three shells the app can spawn are known. A `bash.exe` there could be Git
/// Bash (`/c/…` paths) or System32's WSL launcher (`/mnt/c/…`), and guessing between the two is
/// exactly what this module does not do.
pub fn paste_target_for(file: &str, windows: bool) -> PasteTarget {
    let last = if windows { file.rsplit(['\\', '/']).next() } else { file.rsplit('/').next() };
    let name = last.unwrap_or_default().to_lowercase();
    let base = if windows { name.strip_suffix(".exe").unwrap_or(&name) } else { name.as_str() };
    // The askpass helper as a pane's program is the SSH exit relay, which runs ssh.
    if base == "ssh" || base == "manifold-askpass" {
        return PasteTarget::Remote;
    }
    // PowerShell reads quotes the same on every platform (pwsh is a valid $SHELL there too).
    if base == "pwsh" || base == "powershell" {
        return PasteTarget::Shell(PasteShell::PowerShell);
    }
    if windows {
        return match base {
            "cmd" => PasteTarget::Shell(PasteShell::Cmd),
            "wsl" => PasteTarget::Shell(PasteShell::Wsl),
            _ => PasteTarget::Unknown,
        };
    }
    if base == "fish" {
        return PasteTarget::Shell(PasteShell::Fish);
    }
    let posix = POSIX_SHELLS.contains(&base);
    PasteTarget::Shell(if posix { PasteShell::Posix } else { PasteShell::UnixOther })
}

/// Refused in EVERY shell, before anything else is looked at: all C0 controls (newline and carriage
/// return among them, which a shell treats as Enter, and tab, which it treats as completion), DEL,
/// all C1 controls (U+0085 is a newline to some readers), and the line and paragraph separators
/// U+2028/U+2029. No quoting makes a line break inside one argument safe in a line editor: it
/// submits.
///
/// NOT refused, deliberately: bidi controls and other format characters. They can make the pasted
/// line LOOK different from what it is, but the quoting below is exact for the code points that are
/// really there, and Enter is never pressed.
fn has_line_or_control(path: &str) -> bool {
    path.chars().any(|ch| {
        let c = u32::from(ch);
        c < 0x20 || (0x7f..=0x9f).contains(&c) || c == 0x2028 || c == 0x2029
    })
}

/// POSIX sh, bash, zsh, dash, ksh: single quotes. Inside '…' NOTHING is special, and the only
/// character that can end the word is `'` itself, spelled `'\''`: close, an escaped quote, reopen.
/// Once the controls above are refused, every path has exactly one safe spelling.
fn quote_posix(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// fish: single quotes too, but fish gives `\'` and `\\` a meaning INSIDE them. Escaping both,
/// backslashes first, is exact: fish has no other escape, expansion or history inside '…'.
fn quote_fish(path: &str) -> String {
    format!("'{}'", path.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// PowerShell: a single-quoted string is verbatim, and `'` inside it is written `''`.
///
/// REFUSED: the typographic single quotes U+2018 to U+201B. PowerShell's tokenizer treats all four
/// as single quotes, so any of them ends the string early, and whether doubling them reads back as
/// the same character is a detail we would be betting on.
///
/// NOT refused: `[` and `]`. PowerShell's parser takes them literally here; a cmdlet's `-Path`
/// reads them as a wildcard range even inside single quotes, which `-LiteralPath` answers, as for
/// a typed path. Refusing them would refuse every `app\[id]\page.tsx` a developer drags in.
fn quote_powershell(path: &str) -> Option<String> {
    if path.chars().any(|ch| ('\u{2018}'..='\u{201b}').contains(&ch)) {
        return None;
    }
    Some(format!("'{}'", path.replace('\'', "''")))
}

/// cmd.exe: double quotes, which is all cmd has. Inside "…" the operators are literal, but cmd
/// still EXPANDS there, so REFUSED: `%` (`%NAME%` is replaced inside quotes too), `!` (with delayed
/// expansion on, `!NAME!` is replaced and `^` becomes an escape again), and `"` (cmd cannot escape
/// one inside quotes). Also `$` and `` ` ``: a cmd pane may run Git Bash, wsl or ssh by now, whose
/// shell expands both inside "…" (#506). A trailing backslash is DOUBLED: a program's own argument
/// parser reads `\"` as an escaped quote and swallows the close; `"C:\\"` is still the same folder.
fn quote_cmd(path: &str) -> Option<String> {
    if path.contains(['"', '%', '!', '$', '`']) {
        return None;
    }
    let tail = if path.ends_with('\\') { "\\" } else { "" };
    Some(format!("\"{path}{tail}\""))
}

/// A macOS/Linux shell we do not know by name (tcsh, nushell, elvish, xonsh, …): POSIX single
/// quotes over the characters that read the same inside '…' in all of them. REFUSED: `'` (nushell's
/// raw string cannot hold one), `\` (an escape inside '…' in xonsh) and `!` (csh and tcsh run
/// history expansion even inside single quotes).
fn quote_unix_other(path: &str) -> Option<String> {
    if path.contains(['\'', '\\', '!']) {
        return None;
    }
    Some(format!("'{path}'"))
}

/// JavaScript's `.` in a regular expression: anything but a line terminator.
fn js_dot_all(s: &str) -> bool {
    !s.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// A Windows path as the pane's WSL distro sees it (`windowsPathToWsl`), or `None` when it has no
/// name there.
///
/// `C:\a\b` → `/mnt/c/a/b` (the drive letter lower-cased: WSL mounts drives under lower-case
/// names). A file INSIDE a distro is offered by Explorer as `\\wsl$\<distro>\…` or
/// `\\wsl.localhost\<distro>\…`; that maps to `/…` only for the pane's own distro (another distro's
/// `/home/x` is not this one's). Any other UNC path (a share, the `\\?\` form) has no WSL name.
///
/// What this cannot see: a distro whose wsl.conf moves the automount root away from /mnt. Such a
/// pane gets a /mnt path that does not exist there, which is visible and harmless.
pub fn windows_path_to_wsl(path: &str, distro: Option<&str>) -> Option<String> {
    let mut chars = path.chars();
    if let (Some(letter), Some(':')) = (chars.next(), chars.next())
        && letter.is_ascii_alphabetic()
    {
        let rest = chars.as_str();
        let rest = match rest.chars().next() {
            None => "",
            Some('\\' | '/') if js_dot_all(&rest[1..]) => &rest[1..],
            Some(_) => return None,
        };
        let rest = rest.split(['\\', '/']).collect::<Vec<_>>().join("/");
        let lower = letter.to_ascii_lowercase();
        return Some(if rest.is_empty() {
            format!("/mnt/{lower}")
        } else {
            format!("/mnt/{lower}/{rest}")
        });
    }
    let unc = path.strip_prefix("\\\\")?;
    let host_len = ["wsl$\\", "wsl.localhost\\"]
        .iter()
        .find(|host| unc.get(..host.len()).is_some_and(|h| h.eq_ignore_ascii_case(host)))?
        .len();
    let inside = &unc[host_len..];
    let (name, rest) = match inside.split_once('\\') {
        Some((name, rest)) => (name, rest),
        None => (inside, ""),
    };
    if name.is_empty() || !js_dot_all(rest) || name.to_lowercase() != distro?.to_lowercase() {
        return None;
    }
    Some(format!("/{}", rest.replace('\\', "/")))
}

/// One path, quoted for one shell (`quotePathFor`), or the reason it cannot be.
pub fn quote_path_for(
    path: &str,
    shell: PasteShell,
    wsl_distro: Option<&str>,
) -> Result<String, PathPasteRefusal> {
    if path.is_empty() {
        return Err(PathPasteRefusal::Empty);
    }
    // JavaScript's `length`: UTF-16 units.
    if path.encode_utf16().count() > MAX_PASTE_PATH_LENGTH || has_line_or_control(path) {
        return Err(PathPasteRefusal::Unsupported);
    }
    let quoted = match shell {
        // The mapping replaces every `\`, so the POSIX spelling is right for sh, bash, zsh and
        // fish inside the distro. Its login shell is not known: `!` is refused, as csh and tcsh
        // expand it even inside single quotes (as for `UnixOther`).
        PasteShell::Wsl => {
            let mapped =
                windows_path_to_wsl(path, wsl_distro).ok_or(PathPasteRefusal::NoWslPath)?;
            (!mapped.contains('!')).then(|| quote_posix(&mapped))
        }
        PasteShell::Posix => Some(quote_posix(path)),
        PasteShell::Fish => Some(quote_fish(path)),
        PasteShell::PowerShell => quote_powershell(path),
        PasteShell::Cmd => quote_cmd(path),
        PasteShell::UnixOther => quote_unix_other(path),
    };
    quoted.ok_or(PathPasteRefusal::Unsupported)
}

/// The text a pane gets for a drop (`pastePathsText`): every path quoted for its shell, one space
/// between them, ONE trailing space (the next word the user types starts clean) and never a line
/// terminator. All or nothing: the first path that cannot be quoted refuses the whole drop, so a
/// multi-file drop never arrives with one file silently missing.
pub fn paste_paths_text(
    paths: &[&str],
    target: PasteTarget,
    wsl_distro: Option<&str>,
) -> Result<String, PathPasteRefusal> {
    let shell = match target {
        PasteTarget::Remote => return Err(PathPasteRefusal::Remote),
        PasteTarget::Unknown => return Err(PathPasteRefusal::UnknownShell),
        PasteTarget::Shell(shell) => shell,
    };
    if paths.is_empty() {
        return Err(PathPasteRefusal::Empty);
    }
    if paths.len() > MAX_PASTE_PATHS {
        return Err(PathPasteRefusal::TooMany);
    }
    let quoted: Vec<String> =
        paths.iter().map(|p| quote_path_for(p, shell, wsl_distro)).collect::<Result<_, _>>()?;
    Ok(format!("{} ", quoted.join(" ")))
}

#[cfg(test)]
mod tests;
