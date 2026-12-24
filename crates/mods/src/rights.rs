//! What a mod may reach (#941): nothing beyond drawing and reading without the user's yes, what
//! its `mod.json` named with it, everything (but Manifold's own folders) with the asking off.
//! Every check is here, in Manifold: the mod's JavaScript enforces nothing. Since #1020 the app
//! runs every mod with [`Rights::All`].

use std::fmt;
use std::path::{Path, PathBuf};

use url::Url;

use crate::manifest::{Needs, Places, expand, refused};

/// The hosts plain http may reach.
pub(crate) const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

/// What a running mod may do beyond drawing and reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rights {
    /// No yes for its needs (none asked, or its code changed since).
    Base,
    /// The user's yes for these needs, for this code.
    Needs(Needs),
    /// The asking is off.
    All,
}

/// A call the mod's rights do not cover: what the mod sees as the thrown error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAllowed(pub String);

impl fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NotAllowed: {}", self.0)
    }
}

fn no(why: impl Into<String>) -> NotAllowed {
    NotAllowed(why.into())
}

impl Rights {
    /// `url` as the mod may fetch or open it.
    pub fn url(&self, url: &str) -> Result<Url, NotAllowed> {
        let parsed = Url::parse(url).map_err(|_| no(format!("{url} is not an address")))?;
        let host = parsed.host_str().map(str::to_ascii_lowercase).unwrap_or_default();
        let local = LOCAL_HOSTS.contains(&host.as_str());
        match parsed.scheme() {
            "https" => {}
            "http" if local || matches!(self, Rights::All) => {}
            _ => return Err(no(format!("{url}: only https, and http to this computer"))),
        }
        let needs = match self {
            Rights::All => return Ok(parsed),
            Rights::Base => return Err(no(format!("network to {host} is not in mod.json"))),
            Rights::Needs(needs) => needs,
        };
        let named = needs.network.iter().any(|h| {
            h.name == host
                && match h.port {
                    Some(port) => parsed.port_or_known_default() == Some(port),
                    None => parsed.port().is_none(),
                }
        });
        let shown = match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        };
        if named { Ok(parsed) } else { Err(no(format!("network to {shown} is not in mod.json"))) }
    }

    /// The program to start for `program` with `args`, if a line of `commands` allows it.
    pub fn command(&self, program: &str, args: &[String]) -> Result<PathBuf, NotAllowed> {
        let path = std::env::var("PATH").unwrap_or_default();
        self.command_in(program, args, &path, cfg!(windows))
    }

    /// [`Self::command`] against the `PATH` value `path`.
    pub fn command_in(
        &self,
        program: &str,
        args: &[String],
        path: &str,
        windows: bool,
    ) -> Result<PathBuf, NotAllowed> {
        let same = |a: &str, b: &str| if windows { a.eq_ignore_ascii_case(b) } else { a == b };
        let allowed = match self {
            Rights::All => true,
            Rights::Base => false,
            Rights::Needs(needs) => needs.commands.iter().any(|line| {
                line.first().is_some_and(|p| same(p, program))
                    && args.len() >= line.len() - 1
                    && line[1..].iter().zip(args).all(|(want, got)| want == got)
            }),
        };
        let shown = std::iter::once(program).chain(args.iter().map(String::as_str));
        let shown: Vec<&str> = shown.take(4).collect();
        if !allowed {
            return Err(no(format!("the command {} is not in mod.json", shown.join(" "))));
        }
        let found = if Path::new(program).is_absolute() {
            Some(PathBuf::from(program)).filter(|p| is_program(p))
        } else if program.contains('/') || program.contains('\\') {
            None
        } else {
            manifold_core::shell::find_in_path(program, path, None, windows, is_program)
        };
        let found =
            found.ok_or_else(|| no(format!("{program} is not a program on this computer")))?;
        let exe = found.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if windows && !exe {
            // A .cmd or .bat runs through cmd.exe, which reads its arguments as a shell would.
            return Err(no(format!("{program} is a script for cmd.exe, which mods do not run")));
        }
        Ok(found)
    }

    /// The path a mod may read (or, with `write`, write) for `path`: absolute or under `~/`, with
    /// the link-free place it resolves to inside one of its folders.
    pub fn path(&self, path: &str, write: bool, places: &Places) -> Result<PathBuf, NotAllowed> {
        // Nothing touches the file system before the rights allow the path as written: a path on
        // another computer (a share's `\\server\share`) would make Windows log in there.
        let wanted = expand(path, places)
            .ok_or_else(|| no(format!("{path} is not an absolute path on this computer")))?;
        let kind = if write { "writing" } else { "reading" };
        let folders: Vec<&PathBuf> = match self {
            Rights::Base => return Err(no("files are not in mod.json")),
            Rights::All => Vec::new(),
            Rights::Needs(needs) if write => needs.write.iter().collect(),
            Rights::Needs(needs) => needs.read.iter().chain(&needs.write).collect(),
        };
        let named = matches!(self, Rights::All) || folders.iter().any(|f| wanted.starts_with(f));
        if !named {
            return Err(no(format!("{kind} {path} is not in mod.json")));
        }
        if refused(&wanted, places) {
            return Err(no(format!("{path} is a folder of Manifold's")));
        }
        if let Rights::All = self {
            // shortcut: with the asking off no link is checked, as every file is the mod's
            // anyway; check them too if All must keep Manifold's folders out through a link.
            return Ok(wanted);
        }
        // Resolved, both sides carry the disk's own case, so they are compared exactly.
        let real = resolved(&wanted);
        if !folders.iter().any(|folder| real.starts_with(resolved(folder))) {
            return Err(no(format!("{kind} {path} is not in mod.json")));
        }
        if through_a_link(&wanted, &folders) {
            return Err(no(format!("{path} goes through a link")));
        }
        Ok(real)
    }
}

/// Whether a part of `path` below the folder it lies in is a link (a symbolic link, or a
/// junction on Windows).
fn through_a_link(path: &Path, folders: &[&PathBuf]) -> bool {
    let Some(folder) = folders.iter().find(|f| path.starts_with(f)) else { return false };
    let mut at = folder.to_path_buf();
    for part in path.strip_prefix(folder).into_iter().flat_map(Path::components) {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

/// `path` with its longest existing part as the file system resolves it, the rest as written.
fn resolved(path: &Path) -> PathBuf {
    for (depth, ancestor) in path.ancestors().enumerate() {
        if let Ok(real) = std::fs::canonicalize(ancestor) {
            let rest: Vec<_> = path.components().rev().take(depth).collect();
            return rest.into_iter().rev().fold(real, |p, c| p.join(c));
        }
    }
    path.to_path_buf()
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Host;

    fn needs() -> Needs {
        Needs {
            network: vec![
                Host::parse("github.com").unwrap(),
                Host::parse("localhost:3000").unwrap(),
            ],
            commands: vec![vec!["gh".into(), "run".into(), "list".into()]],
            ..Needs::default()
        }
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn places_in(dir: &Path) -> Places {
        let home = dir.join("home");
        let data = home.join("data");
        std::fs::create_dir_all(&data).unwrap();
        Places { home, refused: vec![data] }
    }

    #[test]
    fn base_allows_no_url_command_or_path() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let base = Rights::Base;
        assert!(base.url("https://github.com/").is_err());
        assert!(base.command_in("gh", &args("run list"), "", false).is_err());
        assert_eq!(
            base.path("~/notes/a.txt", false, &places).unwrap_err().to_string(),
            "NotAllowed: files are not in mod.json"
        );
    }

    #[test]
    fn https_only_except_the_local_hosts() {
        let rights = Rights::Needs(needs());
        assert!(rights.url("https://github.com/x/y").is_ok());
        assert!(rights.url("http://localhost:3000/").is_ok());
        assert!(rights.url("http://github.com/").is_err());
        assert!(rights.url("ftp://github.com/").is_err());
        assert!(rights.url("file:///etc/passwd").is_err());
        assert_eq!(
            rights.url("https://example.com/?d=1").unwrap_err().to_string(),
            "NotAllowed: network to example.com is not in mod.json"
        );
    }

    #[test]
    fn a_bare_host_means_its_default_port() {
        let rights = Rights::Needs(needs());
        assert!(rights.url("https://github.com:443/").is_ok());
        assert!(rights.url("https://github.com:8443/").is_err());
        assert!(rights.url("http://localhost:3001/").is_err());
        assert!(rights.url("https://api.github.com/").is_err());
    }

    #[test]
    fn a_command_needs_its_leading_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let program = if cfg!(windows) { "gh.exe" } else { "gh" };
        let file = dir.path().join(program);
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = dir.path().to_string_lossy().into_owned();
        let rights = Rights::Needs(needs());
        let run = |a: &str| rights.command_in("gh", &args(a), &path, cfg!(windows));
        // Windows' PATH search names it with PATHEXT's case (`gh.EXE`).
        let found = run("run list --json x").unwrap();
        assert!(found.to_string_lossy().eq_ignore_ascii_case(&file.to_string_lossy()));
        assert!(run("run list").is_ok());
        assert!(run("repo delete").is_err());
        assert!(run("run").is_err());
        assert!(rights.command_in("git", &args("run list"), &path, cfg!(windows)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_cmd_shim_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("gh.cmd"), "").unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let err = Rights::Needs(needs()).command_in("gh", &args("run list"), &path, true);
        assert_eq!(
            err.unwrap_err().to_string(),
            "NotAllowed: gh is a script for cmd.exe, which mods do not run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let notes = places.home.join("notes");
        std::fs::create_dir_all(notes.join("real")).unwrap();
        std::os::unix::fs::symlink(notes.join("real"), notes.join("link")).unwrap();
        let rights = Rights::Needs(Needs { read: vec![notes.clone()], ..Needs::default() });
        assert!(rights.path("~/notes/real/a.txt", false, &places).is_ok());
        assert_eq!(
            rights.path("~/notes/link/a.txt", false, &places).unwrap_err().to_string(),
            "NotAllowed: ~/notes/link/a.txt goes through a link"
        );
        // A link pointing out of the folder resolves outside it.
        std::os::unix::fs::symlink(dir.path(), notes.join("out")).unwrap();
        assert!(rights.path("~/notes/out/x", false, &places).is_err());
    }

    #[test]
    fn dot_dot_cannot_leave_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let notes = places.home.join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        let rights = Rights::Needs(Needs { write: vec![notes], ..Needs::default() });
        assert!(rights.path("~/notes/a/../b.txt", true, &places).is_ok());
        assert!(rights.path("~/notes/../secret.txt", false, &places).is_err());
        assert!(rights.path("~/notes/x/../../../etc", false, &places).is_err());
        assert!(rights.path("notes/a.txt", false, &places).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn refused_folders_hold_in_any_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let data = places.refused[0].to_string_lossy().into_owned();
        for spelling in [
            format!("{data}\\config.json"),
            format!("{}\\config.json", data.to_uppercase()),
            format!("\\\\?\\{data}\\config.json"),
            format!("{data}\\"),
            format!("{data}\\x\\..\\config.json"),
        ] {
            assert!(Rights::All.path(&spelling, true, &places).is_err(), "{spelling}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_path_on_another_computer_is_refused_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        for share in [r"\\server\share\x.txt", r"\\?\UNC\server\share\x", r"\\.\pipe\x"] {
            let err = Rights::All.path(share, false, &places).unwrap_err();
            assert!(err.0.ends_with("is not an absolute path on this computer"), "{share}");
        }
    }

    #[test]
    fn all_allows_everything_but_the_refused_folders() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        assert!(Rights::All.url("http://example.com/").is_ok());
        assert!(Rights::All.url("file:///etc/passwd").is_err());
        assert!(Rights::All.path("~/anything/at/all", true, &places).is_ok());
        assert!(Rights::All.path("~/data/manifold.config.json", false, &places).is_err());
    }

    #[test]
    fn writing_needs_a_write_folder() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let notes = places.home.join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        let rights = Rights::Needs(Needs { read: vec![notes], ..Needs::default() });
        assert!(rights.path("~/notes/a.txt", false, &places).is_ok());
        assert_eq!(
            rights.path("~/notes/a.txt", true, &places).unwrap_err().to_string(),
            "NotAllowed: writing ~/notes/a.txt is not in mod.json"
        );
    }

    /// Windows' junction is a link too: a folder of `read` holding one reaches no further.
    #[cfg(windows)]
    #[test]
    fn a_path_through_a_junction_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let places = places_in(dir.path());
        let notes = places.home.join("notes");
        std::fs::create_dir_all(notes.join("real")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(notes.join("link"))
            .arg(notes.join("real"))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let rights = Rights::Needs(Needs { read: vec![notes.clone()], ..Needs::default() });
        assert!(rights.path("~/notes/real/a.txt", false, &places).is_ok());
        assert_eq!(
            rights.path("~/notes/link/a.txt", false, &places).unwrap_err().to_string(),
            "NotAllowed: ~/notes/link/a.txt goes through a link"
        );
    }
}
