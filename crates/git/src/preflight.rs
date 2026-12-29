//! The look before the root probe (#271): what the probe would make git open, read here first.
//!
//! The probe is the one git call before the trust decision, and even it reads the folder's
//! repository config, with every `[include]` / `[includeIf]` in it (no `-c` switches those off),
//! and goes where `core.worktree`, a `.git` file and `commondir` point. A path the folder chose can
//! be a share (`//host/share/x`), and on Windows a look at one is an SMB connection that hands the
//! user's login (NTLM) to that host: no click, no trust needed. So before git runs, this reads
//! what git reads to find the repository, and the probe does not run when that
//! - includes another file at all (`include`, `includeIf`): what that file says is not read here;
//! - names a network or device path: a `.git` file, `commondir`, a config value, git's own prefixes
//!   of a path taken off (a remote's URL aside: only fetch and push go there), or a path git looks
//!   for as it reads the config, through a link to a share;
//! - holds a symbolic link or a junction where git looks, or on the way to a path the folder
//!   names: its target is the folder's choice too;
//! - cannot be read, or parsed as git parses it.
//!
//! Too strict costs a repository that does one of these its git here; too loose costs the login. The
//! walk goes up from the cwd's real path, like git's discovery, but does not stop where git's
//! would: that depends on checks not repeated here (what `HEAD` says, permissions). Every `.git`
//! folder and every folder that looks bare up to the root is checked; only a `.git` file ends it,
//! as it ends git's.

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use trunkr_core::path_links::is_network_path;
use trunkr_core::share_links::leads_to_a_share;

/// Larger than any config, `.git` file or `commondir` git writes; a larger one is refused unread.
const MAX_FILE: u64 = 1 << 20;

/// Why the probe does not run. The details are for tests: the app shows no reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsafe {
    /// A symbolic link or junction, or a file that cannot be looked at.
    Link,
    /// A `.git` file or `commondir` that is not what git writes, or a config git would not parse.
    Unreadable,
    Include,
    NetworkPath,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Missing,
    Dir,
    File,
}

/// Whether the root probe may run in `cwd`: what it would read names nothing outside.
pub fn check(cwd: &Path) -> Result<(), Unsafe> {
    walk(cwd).map(|_| ())
}

/// [`check`], and the folder a `.git` file named where the walk ended at one: resolved and looked
/// at as checked, so a caller follows that path and no other reading of the file (#398).
pub fn walk(cwd: &Path) -> Result<Option<PathBuf>, Unsafe> {
    walk_dirs(cwd).map(|dirs| dirs.map(|(git_dir, _)| git_dir))
}

/// [`walk`], with the common folder of the git folder a `.git` file named as checked: the one its
/// `commondir` names, joined as written, else the git folder itself (#280).
pub(crate) fn walk_dirs(cwd: &Path) -> Result<Option<(PathBuf, PathBuf)>, Unsafe> {
    let real = real(cwd);
    let cwd = real.as_path();
    for dir in cwd.ancestors() {
        let dot = dir.join(".git");
        match look(&dot)? {
            Kind::Missing => {}
            // git stops at a `.git` file: it is the repository, or git fails.
            Kind::File => {
                let target = beside(cwd, dir, &pointer(&dot, "gitdir: ")?)?;
                let common = check_git_dir(cwd, &target)?;
                return Ok(Some((target, common)));
            }
            Kind::Dir => {
                check_git_dir(cwd, &dot)?;
            }
        }
        // git takes a folder for a bare repository when it looks like one.
        if look(&dir.join("HEAD"))? != Kind::Missing {
            check_git_dir(cwd, dir)?;
        }
    }
    Ok(None)
}

/// The git folder of the checkout on `root` and the one all its repository's worktrees share, read
/// without git. `None` where they are not plain to see, or on a share.
pub(crate) fn dirs_at(root: &Path) -> Option<(PathBuf, PathBuf)> {
    if is_network_path(&root.to_string_lossy()) {
        return None;
    }
    let dot = root.join(".git");
    match look(&dot).ok()? {
        Kind::Dir => Some((dot.clone(), dot)),
        Kind::File => walk_dirs(root).ok()?,
        Kind::Missing => None,
    }
}

/// Where the walk starts, and so where the probe must run: git searches from where it stands, the
/// cwd with its links resolved, so its parents are not the ones written. The shell went through
/// those links already. As written when it cannot be resolved.
pub fn real(cwd: &Path) -> PathBuf {
    fs::canonicalize(cwd).map(plain).unwrap_or_else(|_| cwd.to_path_buf())
}

/// `canonicalize` writes `\\?\C:\x` on Windows, where `/` and `..` are no separators and no
/// parent: back to `C:\x` (and `\\?\UNC\h\s` to `\\h\s`).
fn plain(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else { return path };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// A repository folder: what git looks at there to accept it, and its config. Gives its common
/// folder.
fn check_git_dir(cwd: &Path, git_dir: &Path) -> Result<PathBuf, Unsafe> {
    for name in ["HEAD", "objects", "refs"] {
        look(&git_dir.join(name))?;
    }
    let common = match look(&git_dir.join("commondir"))? {
        Kind::Missing => git_dir.to_path_buf(),
        Kind::File => beside(cwd, git_dir, &pointer(&git_dir.join("commondir"), "")?)?,
        Kind::Dir => return Err(Unsafe::Unreadable),
    };
    for name in ["HEAD", "objects", "refs"] {
        look(&common.join(name))?;
    }
    check_config(cwd, git_dir, &common.join("config"))?;
    // Read only with `extensions.worktreeConfig`, checked either way.
    check_config(cwd, git_dir, &git_dir.join("config.worktree"))?;
    Ok(common)
}

fn check_config(cwd: &Path, git_dir: &Path, file: &Path) -> Result<(), Unsafe> {
    match look(file)? {
        Kind::Missing => return Ok(()),
        Kind::Dir => return Err(Unsafe::Unreadable),
        Kind::File => {}
    }
    let text = read(file, MAX_FILE)?;
    parse_config(&text, &mut |entry| {
        let section = entry.section.split('.').next().unwrap_or_default();
        if section == "include" || section == "includeif" {
            return Err(Unsafe::Include);
        }
        let Some(value) = entry.value.as_deref() else { return Ok(()) };
        let url = ["url", "pushurl", "insteadof", "pushinsteadof"].contains(&entry.key.as_str());
        if !url && names_a_share(cwd, value, &leads_to_a_share) {
            return Err(Unsafe::NetworkPath);
        }
        // A relative `core.worktree` counts from the repository folder, and git goes there. By its
        // bytes: a lossy reading would look at another path than git's.
        if entry.section == "core" && entry.key == "worktree" {
            let path = std::str::from_utf8(value).map_err(|_| Unsafe::Unreadable)?;
            beside(cwd, git_dir, path)?;
        }
        Ok(())
    })
}

/// Whether git may go to a share for this value: it leaves a whole path behind `%(prefix)/` as it is.
/// One behind `:(optional)` it looks for already as it reads the config, from the folder it stands in or
/// the checkout's, so no link on the way there may lead to a share either: `away` answers that. Windows
/// takes a `..` and the step before it away by the text alone, whatever that step is a link to, and
/// counts `C:x` from a folder of that drive nobody here knows: such a way is not to be told.
fn names_a_share(cwd: &Path, value: &[u8], away: &dyn Fn(&Path, &Path) -> bool) -> bool {
    const OPTIONAL: &str = ":(optional)";
    // A share starts with plain ASCII, which a lossy reading keeps.
    let text = String::from_utf8_lossy(value);
    let (mut path, mut optional) = (&*text, false);
    while let Some(prefix) = [OPTIONAL, "%(prefix)/"].into_iter().find(|prefix| {
        path.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    }) {
        optional |= prefix == OPTIONAL;
        path = &path[prefix.len()..];
    }
    let through_a_link = |dir: &Path| {
        let whole = dir.join(path);
        whole.ancestors().last().is_some_and(|top| away(top, &whole))
    };
    let untold = |path: &Path| {
        let on_a_drive = matches!(path.components().next(), Some(Component::Prefix(_)));
        on_a_drive && !path.has_root()
            || cfg!(windows) && path.components().any(|step| step == Component::ParentDir)
    };
    is_network_path(path)
        // Not text: git would look at another path than this.
        || optional
            && (std::str::from_utf8(value).is_err()
                || untold(Path::new(path))
                || cwd.ancestors().any(through_a_link))
}

/// A file or folder, looked at without following a link: a link is refused, and so is anything
/// that cannot be looked at but is there, and anything else (a FIFO would hold the read).
fn look(path: &Path) -> Result<Kind, Unsafe> {
    match fs::symlink_metadata(path) {
        // On Windows, junctions too (a name-surrogate reparse point).
        Ok(meta) if meta.file_type().is_symlink() => Err(Unsafe::Link),
        Ok(meta) if meta.is_dir() => Ok(Kind::Dir),
        Ok(meta) if meta.is_file() => Ok(Kind::File),
        Ok(_) => Err(Unsafe::Unreadable),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            Ok(Kind::Missing)
        }
        Err(_) => Err(Unsafe::Link),
    }
}

/// A file [`look`] found, opened again and read ([`open`]). One longer than `max` is refused.
pub fn read(path: &Path, max: u64) -> Result<Vec<u8>, Unsafe> {
    let mut bytes = Vec::new();
    match open(path)?.take(max + 1).read_to_end(&mut bytes) {
        Ok(n) if n as u64 <= max => Ok(bytes),
        _ => Err(Unsafe::Unreadable),
    }
}

#[cfg(test)]
thread_local! {
    /// How many files [`open`] was asked for on this thread.
    pub(crate) static OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Opens a file without following a link and without waiting, and only when the handle shows a plain
/// one: it may have been swapped since it was looked at (a FIFO would hold the open, and with it every
/// pane's git).
pub(crate) fn open(path: &Path) -> Result<fs::File, Unsafe> {
    #[cfg(test)]
    OPENED.set(OPENED.get() + 1);
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link itself, which is no plain file below (a symlink
        // or junction: a name surrogate).
        open.custom_flags(0x0020_0000);
    }
    let file = open.open(path).map_err(|_| Unsafe::Unreadable)?;
    let meta = file.metadata().map_err(|_| Unsafe::Unreadable)?;
    if !meta.is_file() {
        return Err(Unsafe::Unreadable);
    }
    // A plain file that is a reparse point all the same (a OneDrive placeholder, a deduplicated
    // file) reads only through its filter, which the flag above skips: opened the normal way.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return fs::File::open(path).map_err(|_| Unsafe::Unreadable);
        }
    }
    Ok(file)
}

/// The path in a `.git` file (after `gitdir: `) or `commondir`, as git reads it: line ends off
/// the end.
pub(crate) fn pointer(file: &Path, prefix: &str) -> Result<String, Unsafe> {
    let text = String::from_utf8(read(file, MAX_FILE)?).map_err(|_| Unsafe::Unreadable)?;
    let path = text.strip_prefix(prefix).ok_or(Unsafe::Unreadable)?;
    let path = path.trim_end_matches(['\n', '\r']);
    if path.is_empty() { Err(Unsafe::Unreadable) } else { Ok(path.to_owned()) }
}

/// Where a path the folder wrote leads, from `base`: never a network or device path, and no link
/// on the way, every folder looked at as written before a `..` leaves it (Unix resolves `..` after
/// a link, Windows before). The real cwd's own folders are skipped: the shell is in them already.
fn beside(cwd: &Path, base: &Path, target: &str) -> Result<PathBuf, Unsafe> {
    if is_network_path(target.trim_start()) {
        return Err(Unsafe::NetworkPath);
    }
    let path = base.join(target);
    let mut walked = PathBuf::new();
    for part in path.components() {
        walked.push(part);
        if matches!(part, Component::Normal(_)) && !cwd.starts_with(&walked) {
            look(&walked)?;
        }
    }
    Ok(path)
}

/// One `section.key = value` of a config file. The section in lower case with its subsection
/// after a dot (as written, for `[a "b"]`); `value` is `None` for a bare `key`.
struct Entry {
    section: String,
    key: String,
    value: Option<Vec<u8>>,
}

/// A config file as git's own parser (`config.c`) reads it, every entry handed to `each`.
/// Anything git refuses is refused here too, so the two never read a file differently.
fn parse_config(
    text: &[u8],
    each: &mut dyn FnMut(&Entry) -> Result<(), Unsafe>,
) -> Result<(), Unsafe> {
    let mut src = Source { text: text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text), at: 0 };
    let mut section = String::new();
    let mut comment = false;
    loop {
        let Some(c) = src.next() else { return Ok(()) };
        match c {
            b'\n' => comment = false,
            _ if comment || is_space(c) => {}
            b'#' | b';' => comment = true,
            b'[' => section = header(&mut src)?,
            c if c.is_ascii_alphabetic() => {
                let mut key = String::from(c.to_ascii_lowercase() as char);
                let mut c = src.next();
                while let Some(k) = c.filter(|&k| is_key_char(k)) {
                    key.push(k.to_ascii_lowercase() as char);
                    c = src.next();
                }
                while matches!(c, Some(b' ' | b'\t')) {
                    c = src.next();
                }
                let value = match c {
                    None | Some(b'\n') => None,
                    Some(b'=') => Some(value(&mut src)?),
                    Some(_) => return Err(Unsafe::Unreadable),
                };
                if section.is_empty() {
                    return Err(Unsafe::Unreadable);
                }
                each(&Entry { section: section.clone(), key, value })?;
            }
            _ => return Err(Unsafe::Unreadable),
        }
    }
}

/// git's `get_next_char`: CR LF reads as LF.
struct Source<'a> {
    text: &'a [u8],
    at: usize,
}

impl Source<'_> {
    fn next(&mut self) -> Option<u8> {
        let c = *self.text.get(self.at)?;
        self.at += 1;
        if c == b'\r' && self.text.get(self.at) == Some(&b'\n') {
            self.at += 1;
            return Some(b'\n');
        }
        Some(c)
    }
}

/// git's own `isspace`: no form feed, no vertical tab.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

fn is_key_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-'
}

/// After `[`: `name]`, `name.sub]` or `name "sub"]`.
fn header(src: &mut Source) -> Result<String, Unsafe> {
    let mut name = String::new();
    let mut c = loop {
        match src.next().ok_or(Unsafe::Unreadable)? {
            b']' => return Ok(name),
            c if is_space(c) => break c,
            c if is_key_char(c) || c == b'.' => name.push(c.to_ascii_lowercase() as char),
            _ => return Err(Unsafe::Unreadable),
        }
    };
    while is_space(c) {
        if c == b'\n' {
            return Err(Unsafe::Unreadable);
        }
        c = src.next().ok_or(Unsafe::Unreadable)?;
    }
    if c != b'"' {
        return Err(Unsafe::Unreadable);
    }
    let mut sub = Vec::new();
    loop {
        match src.next().ok_or(Unsafe::Unreadable)? {
            b'\n' => return Err(Unsafe::Unreadable),
            b'"' => break,
            b'\\' => match src.next().ok_or(Unsafe::Unreadable)? {
                b'\n' => return Err(Unsafe::Unreadable),
                c => sub.push(c),
            },
            c => sub.push(c),
        }
    }
    if src.next() != Some(b']') {
        return Err(Unsafe::Unreadable);
    }
    Ok(format!("{name}.{}", String::from_utf8_lossy(&sub)))
}

/// After `=`, git's `parse_value`: blanks around it dropped, quotes and escapes resolved, a
/// comment cut off, a backslash at the line end going on in the next line.
fn value(src: &mut Source) -> Result<Vec<u8>, Unsafe> {
    let mut out = Vec::new();
    let (mut quote, mut comment, mut space) = (false, false, 0);
    loop {
        let c = src.next().unwrap_or(b'\n');
        if c == b'\n' {
            return if quote { Err(Unsafe::Unreadable) } else { Ok(out) };
        }
        if comment {
            continue;
        }
        if is_space(c) && !quote {
            if !out.is_empty() {
                space += 1;
            }
            continue;
        }
        if !quote && (c == b';' || c == b'#') {
            comment = true;
            continue;
        }
        out.extend(std::iter::repeat_n(b' ', space));
        space = 0;
        match c {
            b'\\' => match src.next().unwrap_or(b'\n') {
                b'\n' => {}
                b't' => out.push(b'\t'),
                b'b' => out.push(8),
                b'n' => out.push(b'\n'),
                c @ (b'\\' | b'"') => out.push(c),
                _ => return Err(Unsafe::Unreadable),
            },
            b'"' => quote = !quote,
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a `.git` that git accepts (`HEAD`, `objects`, `refs`) and `config` as given.
    fn repo(parent: &Path, name: &str, config: &str) -> PathBuf {
        let dir = parent.join(name);
        git_dir(&dir.join(".git"), config);
        dir
    }

    fn git_dir(dir: &Path, config: &str) {
        fs::create_dir_all(dir.join("objects")).unwrap();
        fs::create_dir_all(dir.join("refs")).unwrap();
        fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dir.join("config"), config).unwrap();
    }

    const PLAIN: &str = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n";

    fn parsed(text: &str) -> Result<Vec<(String, String, Option<String>)>, Unsafe> {
        let mut out = Vec::new();
        parse_config(text.as_bytes(), &mut |e| {
            let value = e.value.as_ref().map(|v| String::from_utf8_lossy(v).into_owned());
            out.push((e.section.clone(), e.key.clone(), value));
            Ok(())
        })?;
        Ok(out)
    }

    fn entry(section: &str, key: &str, value: &str) -> (String, String, Option<String>) {
        (section.into(), key.into(), Some(value.into()))
    }

    #[test]
    fn the_parser_reads_values_as_git_does() {
        let text =
            "\u{feff}[Core] Bare = false ; no\n[remote \"Or\\\"g\"]\r\n  url = \" a\\tb \" # c\n";
        assert_eq!(
            parsed(text).unwrap(),
            [entry("core", "bare", "false"), entry("remote.Or\"g", "url", " a\tb ")]
        );
        // Two headers on one line, a bare key, a value going on in the next line.
        let text = "[a][b.C]k\n[c]x = one \\\n two\n";
        assert_eq!(
            parsed(text).unwrap(),
            [("b.c".into(), "k".into(), None), entry("c", "x", "one  two")]
        );
        assert_eq!(parsed("#[include]\n; [include]\n").unwrap(), []);
    }

    #[test]
    fn what_git_refuses_to_parse_is_refused() {
        for text in [
            "k = v\n",
            "[a]\nk = \"open\n",
            "[a]\nk = \\x\n",
            "[a \"b\nc\"]\n",
            "[a b]\n",
            "[a!]\n",
            "[a]\n1k = v\n",
            "[a]\nk # v\n",
            "[a",
            "[a\n]\n",
            "[a]\n\x0ck = v\n",
        ] {
            assert_eq!(parsed(text), Err(Unsafe::Unreadable), "{text:?}");
        }
    }

    #[test]
    fn a_plain_repository_and_no_repository_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = repo(tmp.path(), "app", PLAIN);
        fs::create_dir(dir.join("src")).unwrap();
        assert_eq!(check(&dir), Ok(()));
        assert_eq!(check(&dir.join("src")), Ok(()));
        assert_eq!(check(tmp.path()), Ok(()));
        assert_eq!(check(&tmp.path().join("gone")), Ok(()));
        // A remote on a share is only reached by fetch and push.
        let share = "[remote \"o\"]\n\turl = //server/git/app.git\n\tpushurl = \\\\\\\\s\\\\g\n";
        assert_eq!(check(&repo(tmp.path(), "remote", share)), Ok(()));
    }

    #[test]
    fn an_include_of_any_kind_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, config) in [
            "[include]\n\tpath = //attacker.example/share/x\n",
            "[include]\n\tpath = local.cfg\n",
            "[includeIf \"gitdir:/x/\"]\n\tpath = x\n",
            "[INCLUDE]path=x",
            "[core][include]path=x",
            "[includeif.x]\n\tpath = x\n",
        ]
        .into_iter()
        .enumerate()
        {
            let dir = repo(tmp.path(), &format!("r{i}"), config);
            fs::create_dir(dir.join("deep")).unwrap();
            assert_eq!(check(&dir.join("deep")), Err(Unsafe::Include), "{config:?}");
        }
    }

    #[test]
    fn a_network_path_in_a_value_is_refused_however_it_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, config) in [
            "[core]\n\tworktree = //host/share\n",
            "[core]\n\tworktree = \"\\\\\\\\host\\\\share\"\n",
            "[core]\n\tworktree = \\\n  //./pipe/x\n",
            "[core]\n\texcludesFile = /\\\\host\\\\x\n",
            "[x]\n\ty = \\\\??\\\\UNC\\\\host\\\\s\n",
        ]
        .into_iter()
        .enumerate()
        {
            let dir = repo(tmp.path(), &format!("r{i}"), config);
            assert_eq!(check(&dir), Err(Unsafe::NetworkPath), "{config:?}");
        }
        // In a comment it is no value.
        assert_eq!(check(&repo(tmp.path(), "c", "[x]\n\ty = a ; //host/x\n")), Ok(()));
    }

    #[test]
    fn a_path_behind_a_prefix_of_git_s_own_counts_like_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let checked = |name: &str, value: &str| {
            let config = format!("[core]\n\tbare = false\n\texcludesFile = \"{value}\"\n");
            check(&repo(tmp.path(), name, &config))
        };
        for (i, value) in [
            ":(optional)//host/share/x",
            ":(OPTIONAL)//host/share/x",
            ":(optional)%(prefix)///host/share/x",
            "%(prefix)/:(optional)//host/share/x",
            "%(prefix)///host/share/x",
            "%(PREFIX)/%(prefix)///host/share/x",
            ":(optional)\\\\\\\\host\\\\share\\\\x",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(checked(&format!("r{i}"), value), Err(Unsafe::NetworkPath), "{value}");
        }
        assert_eq!(checked("own", "%(prefix)/etc/ignore"), Ok(()));
        for (i, value) in [":(optional).git-blame-ignore-revs", ":(optional)~/x"].iter().enumerate()
        {
            assert_eq!(checked(&format!("here{i}"), value), Ok(()), "{value}");
        }
        // An address is no path: only a fetch goes there.
        let url = "[remote \"o\"]\n\turl = :(optional)//server/git/app.git\n";
        assert_eq!(check(&repo(tmp.path(), "remote", url)), Ok(()));
    }

    #[test]
    fn an_optional_path_goes_through_no_link_to_a_share() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, cwd) = (tmp.path().join("app"), tmp.path().join("app").join("src"));
        let link = root.join("docs");
        let away = |top: &Path, whole: &Path| {
            assert!(top.has_root() && top.parent().is_none(), "{top:?}");
            whole.starts_with(&link)
        };
        let names = |value: &str| names_a_share(&cwd, value.as_bytes(), &away);
        assert!(names(":(optional)docs/ignore"), "from the checkout's folder");
        assert!(names(&format!(":(optional){}", link.join("x").display())), "by its whole path");
        assert!(!names(":(optional)ignore") && !names(":(optional)src/docs/ignore"));
        // Elsewhere no path leads to a share, and `C:` is a name as any other.
        for way in ["a/../docs/x", r"a\..\docs\x", "../x", "C:docs/x", "C:"] {
            assert_eq!(names(&format!(":(optional){way}")), cfg!(windows), "{way}");
            assert!(!names(way), "nobody looks for {way} yet");
        }
        assert!(!names(":(optional)C:/x") && !names(":(optional)a..b/x"));
        assert!(!names("docs/ignore"), "nobody looks for that one yet");
        assert!(names_a_share(&cwd, b":(optional)\xff", &away), "not text");
    }

    #[test]
    fn a_git_file_or_commondir_on_a_share_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, target) in ["//host/share/x", "\\\\host\\share", "//./pipe/x", "\\\\?\\UNC\\h\\s"]
            .into_iter()
            .enumerate()
        {
            let dir = tmp.path().join(format!("f{i}"));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join(".git"), format!("gitdir: {target}\n")).unwrap();
            assert_eq!(check(&dir), Err(Unsafe::NetworkPath), "{target}");

            let dir = repo(tmp.path(), &format!("c{i}"), PLAIN);
            fs::write(dir.join(".git").join("commondir"), format!("{target}\n")).unwrap();
            assert_eq!(check(&dir), Err(Unsafe::NetworkPath), "{target}");
        }
        let dir = tmp.path().join("bad");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".git"), "gitdir:x\n").unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Unreadable));
    }

    #[test]
    fn a_git_file_is_followed_to_the_config_it_names() {
        let tmp = tempfile::tempdir().unwrap();
        // A submodule's shape: `.git` file and `core.worktree`, both relative.
        let main = repo(tmp.path(), "main", PLAIN);
        let sub = main.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(".git"), "gitdir: ../.git/modules/sub\r\n").unwrap();
        let modules = main.join(".git").join("modules").join("sub");
        git_dir(&modules, "[core]\n\tworktree = ../../../sub\n");
        assert_eq!(check(&sub), Ok(()));

        fs::write(modules.join("config"), "[include]\n\tpath = x\n").unwrap();
        assert_eq!(check(&sub), Err(Unsafe::Include));

        // A linked worktree's shape: the config comes from the common folder.
        fs::write(modules.join("config"), PLAIN).unwrap();
        // The real path, as git writes it: macOS's temp folder lies behind the link `/var`.
        let real = plain(fs::canonicalize(tmp.path()).unwrap());
        let common = repo(&real, "common", "[include]\n\tpath = x\n").join(".git");
        fs::write(modules.join("commondir"), common.to_str().unwrap()).unwrap();
        assert_eq!(check(&sub), Err(Unsafe::Include));
        fs::write(common.join("config"), PLAIN).unwrap();
        assert_eq!(check(&sub), Ok(()));
        fs::write(modules.join("config.worktree"), "[core]\nworktree = //h/s\n").unwrap();
        assert_eq!(check(&sub), Err(Unsafe::NetworkPath));
    }

    #[test]
    fn the_walk_goes_on_where_git_might() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = repo(tmp.path(), "outer", "[include]\n\tpath = x\n");
        // A `.git` folder git does not accept: git goes on up.
        let inner = outer.join("inner");
        fs::create_dir_all(inner.join(".git")).unwrap();
        assert_eq!(check(&inner), Err(Unsafe::Include));
        // Nor one whose `HEAD` git refuses: that takes reading it as git does, so even one that
        // looks whole does not end the walk.
        git_dir(&inner.join(".git"), PLAIN);
        fs::write(inner.join(".git").join("HEAD"), "not-a-valid-head\n").unwrap();
        assert_eq!(check(&inner), Err(Unsafe::Include));
        // A folder that looks bare.
        let bare = tmp.path().join("bare.git");
        git_dir(&bare, "[include]\n\tpath = x\n");
        assert_eq!(check(&bare), Err(Unsafe::Include));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_git_looks_is_refused() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let real = repo(tmp.path(), "real", PLAIN);

        let dir = tmp.path().join("linked");
        fs::create_dir(&dir).unwrap();
        symlink(real.join(".git"), dir.join(".git")).unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Link));

        let dir = repo(tmp.path(), "config", PLAIN);
        fs::remove_file(dir.join(".git").join("config")).unwrap();
        symlink(real.join(".git").join("config"), dir.join(".git").join("config")).unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Link));

        // A `.git` file whose path goes through a link.
        let dir = tmp.path().join("through");
        fs::create_dir(&dir).unwrap();
        symlink(&real, dir.join("hop")).unwrap();
        fs::write(dir.join(".git"), "gitdir: hop/.git\n").unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Link));

        // A `..` after a link leaves the link's target, not the folder written before it.
        let evil = repo(tmp.path(), "evil", "[include]\n\tpath = x\n");
        fs::create_dir(evil.join("child")).unwrap();
        let decoy = repo(tmp.path(), "decoy", PLAIN);
        symlink(evil.join("child"), decoy.join("hop")).unwrap();
        let dir = tmp.path().join("dotdot");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".git"), "gitdir: ../decoy/hop/../.git\n").unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Link));

        // The pane's own folder may sit under a link: the shell went through it already.
        let via = tmp.path().join("via");
        symlink(&real, &via).unwrap();
        assert_eq!(check(&via), Ok(()));
        // But git searches from where the link leads, and so does the walk.
        let alias = tmp.path().join("alias");
        symlink(evil.join("child"), &alias).unwrap();
        assert_eq!(check(&alias), Err(Unsafe::Include));
    }

    #[cfg(unix)]
    #[test]
    fn a_special_file_where_git_reads_is_refused_unread() {
        // A FIFO would hold the read until someone writes; a socket stands in for it here.
        let tmp = tempfile::tempdir().unwrap();
        let dir = repo(tmp.path(), "fifo", PLAIN);
        let config = dir.join(".git").join("config");
        fs::remove_file(&config).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(&config).unwrap();
        assert!(look(&config) == Err(Unsafe::Unreadable), "a special file counts as a file");
        assert_eq!(check(&dir), Err(Unsafe::Unreadable));
    }

    #[test]
    fn a_worktree_that_is_not_utf8_is_refused_but_a_latin1_name_is_not() {
        // Read lossily, the walk would look at `x\u{FFFD}`, git at the folder really named there.
        let tmp = tempfile::tempdir().unwrap();
        let dir = repo(tmp.path(), "bytes", PLAIN);
        let config = dir.join(".git").join("config");
        fs::write(&config, b"[core]\n\tworktree = x\xff/..\n").unwrap();
        assert_eq!(check(&dir), Err(Unsafe::Unreadable));
        fs::write(&config, b"[user]\n\tname = J\xfcrgen\n").unwrap();
        assert_eq!(check(&dir), Ok(()));
    }

    #[test]
    fn a_link_swapped_in_after_the_look_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        fs::write(&config, PLAIN).unwrap();
        assert_eq!(read(&config, MAX_FILE), Ok(PLAIN.as_bytes().to_vec()));
        let link = tmp.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&config, &link).unwrap();
        // Windows makes one only elevated or in developer mode.
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&config, &link).is_err() {
                return;
            }
        }
        assert_eq!(read(&link, MAX_FILE), Err(Unsafe::Unreadable));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_swapped_in_after_the_look_does_not_hold_the_read() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("config");
        let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a valid C string; mkfifo only makes the node.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(read(&fifo, MAX_FILE)));
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(got.expect("the open waits for a writer"), Err(Unsafe::Unreadable));
    }
}
