//! What a pane's shell is: which program, in which folder, with which environment, and what is
//! typed into it once it runs. Kept pure: `PATH`, the file system and the clock are handed in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::js::js_truthy;
use crate::names;
use crate::server_place::ServerPlace;
use crate::ssh::SshRef;

/// The shells a setting can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    System,
    Pwsh,
    Powershell,
    Cmd,
    Wsl,
    Zsh,
    Bash,
    Sh,
    Fish,
}

impl ShellKind {
    pub const ALL: [ShellKind; 9] = [
        ShellKind::System,
        ShellKind::Pwsh,
        ShellKind::Powershell,
        ShellKind::Cmd,
        ShellKind::Wsl,
        ShellKind::Zsh,
        ShellKind::Bash,
        ShellKind::Sh,
        ShellKind::Fish,
    ];

    /// The kind a config value names, `None` for anything else.
    pub fn parse(value: &str) -> Option<ShellKind> {
        ShellKind::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The shell `program` is, by its file's name; `None` for none of these.
    pub fn of_program(program: &Path) -> Option<ShellKind> {
        let name = program.file_stem()?.to_string_lossy().to_lowercase();
        ShellKind::parse(&name).filter(|kind| *kind != ShellKind::System)
    }

    /// The name in the config.
    pub fn as_str(self) -> &'static str {
        match self {
            ShellKind::System => "system",
            ShellKind::Pwsh => "pwsh",
            ShellKind::Powershell => "powershell",
            ShellKind::Cmd => "cmd",
            ShellKind::Wsl => "wsl",
            ShellKind::Zsh => "zsh",
            ShellKind::Bash => "bash",
            ShellKind::Sh => "sh",
            ShellKind::Fish => "fish",
        }
    }
}

/// The shell a pane spawns. The pane's own pick wins over its workspace's — but whichever of the
/// two is set at all decides, and only as a kind this app knows: an unknown one (written by a newer
/// version, arriving through sync) falls to the global setting, not to the next level.
pub fn spawn_shell_kind(
    pane: Option<&str>,
    workspace: Option<&str>,
    global: ShellKind,
) -> ShellKind {
    pane.or(workspace).and_then(ShellKind::parse).unwrap_or(global)
}

/// The program a shell kind runs, its arguments, and what it adds to the pane's environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellSpec {
    pub file: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// A shell that runs one command and ends with its exit code, with nobody there to answer it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Once {
    pub file: PathBuf,
    pub args: Vec<String>,
    /// The end of the command line as it is: cmd reads it by rules of its own.
    pub raw: Option<String>,
}

/// How the shell of `spec` runs `command` once: as a pane with it would, so with what the user's own
/// start files set, which is where their tools are found.
pub fn once(spec: &ShellSpec, command: &str) -> Once {
    let stem = spec.file.to_string_lossy().to_ascii_lowercase();
    let stem = stem.rsplit(['/', '\\']).next().unwrap_or_default().trim_end_matches(".exe");
    let words = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
    let (args, raw) = match stem {
        "cmd" => (Vec::new(), Some(format!("/s /c \"{command}\""))),
        "powershell" | "pwsh" => {
            // Alone it would say 1 for any other code.
            let ends = "if (-not $?) { if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }";
            let script = format!("{command}\n{ends}");
            (words(&["-NoLogo", "-NonInteractive", "-Command", &script]), None)
        }
        "wsl" => (words(&["-e", "bash", "-l", "-i", "-c", command]), None),
        // Many put their tools into the file only an interactive one reads.
        "zsh" | "bash" | "fish" => (words(&["-l", "-i", "-c", command]), None),
        _ => (words(&["-l", "-c", command]), None),
    };
    Once { file: spec.file.clone(), args, raw }
}

/// What [`resolve_shell`] may look at.
pub struct ShellEnv<'a> {
    pub windows: bool,
    /// `$SHELL`: the user's login shell on Unix.
    pub shell_env: Option<&'a str>,
    /// `%SystemRoot%` on Windows.
    pub system_root: Option<&'a str>,
    /// `%PROMPT%` on Windows: cmd's own prompt, which its folder report goes in front of.
    pub prompt: Option<&'a str>,
    /// The absolute path of a command on `PATH`, if there is one.
    pub which: &'a dyn Fn(&str) -> Option<PathBuf>,
}

pub fn resolve_shell(kind: ShellKind, env: &ShellEnv) -> ShellSpec {
    if env.windows { resolve_windows(kind, env) } else { resolve_unix(kind, env) }
}

fn resolve_unix(kind: ShellKind, env: &ShellEnv) -> ShellSpec {
    // A login shell, so PATH and the rc files load.
    let login = vec!["-l".to_owned()];
    let fallback = match kind {
        ShellKind::Zsh => Some("/bin/zsh"),
        ShellKind::Bash => Some("/bin/bash"),
        ShellKind::Sh => Some("/bin/sh"),
        ShellKind::Fish => Some("/usr/bin/fish"),
        _ => None,
    };
    if let Some(fallback) = fallback {
        let file = (env.which)(kind.as_str()).unwrap_or_else(|| fallback.into());
        return ShellSpec { file, args: login, env: Vec::new() };
    }
    // `system`, or a Windows shell asked for on Unix: the user's $SHELL, else what there is.
    let own = env.shell_env.filter(|shell| shell.starts_with('/')).map(PathBuf::from);
    let found = || ["zsh", "bash"].into_iter().find_map(env.which);
    let file = own.or_else(found).unwrap_or_else(|| "/bin/sh".into());
    ShellSpec { file, args: login, env: Vec::new() }
}

/// Windows shells always run by absolute path, never by bare name (Trunkr #761): the search for
/// a bare name starts in our own working directory, where anything could sit. cmd, powershell and
/// wsl ship with Windows at one fixed place under `%SystemRoot%`, so they are taken from there,
/// not from `PATH` (which anything earlier on it could outrank). pwsh has no fixed place: it is a
/// `PATH` lookup, and without one it is Windows PowerShell. No bare-name fallback anywhere — a
/// wrong absolute path fails loudly instead of quietly starting something planted.
///
/// Their prompts report the folder (#1036): PowerShell's `cd` moves no process folder, so the OS
/// cannot tell it. PowerShell and pwsh start with [`POWERSHELL_REPORT`], cmd with
/// [`cmd_prompt`]; WSL's Linux shell is the user's own.
fn resolve_windows(kind: ShellKind, env: &ShellEnv) -> ShellSpec {
    let powershell = || ShellSpec {
        file: PathBuf::new(),
        args: ["-NoExit", "-EncodedCommand", &powershell_encoded(POWERSHELL_REPORT)]
            .map(String::from)
            .into(),
        env: Vec::new(),
    };
    match kind {
        ShellKind::Cmd => ShellSpec {
            file: in_box(kind, env),
            args: Vec::new(),
            env: vec![("PROMPT".into(), cmd_prompt(env.prompt))],
        },
        ShellKind::Wsl => ShellSpec { file: in_box(kind, env), args: Vec::new(), env: Vec::new() },
        ShellKind::Powershell => ShellSpec { file: in_box(kind, env), ..powershell() },
        // `system`, pwsh, or a Unix shell asked for on Windows.
        _ => ShellSpec {
            file: (env.which)("pwsh").unwrap_or_else(|| in_box(ShellKind::Powershell, env)),
            ..powershell()
        },
    }
}

/// What a PowerShell pane runs after its profile (#1036): the `prompt` the profile left, with what
/// a pane reads in front: how the last command ended (OSC 133 D, only where one ran), the folder
/// while the location is one on disk (OSC 7, a `%` escaped, `\` as `/`), and that a prompt begins
/// (OSC 133 A). The profile's prompt runs within the first statement, so it still reads the last
/// command's `$?`, as this does, and sees none of these variables; its text stays as it was.
/// Under a profile's `Set-StrictMode` a variable nobody set yet is an error, and the prompt would be
/// PowerShell's bare one.
pub const POWERSHELL_REPORT: &str = r#"$global:__trunkrPrompt = $function:prompt
$global:__trunkrLast = 0
function global:prompt {
  $__trunkrOk, $__trunkrOwn = $?, (& $global:__trunkrPrompt)
  $__trunkrEsc = [string][char]27
  $__trunkrOut = ''
  $__trunkrRan = Get-History -Count 1
  if ($__trunkrRan -and $__trunkrRan.Id -ne $global:__trunkrLast) {
    $global:__trunkrLast = $__trunkrRan.Id
    $__trunkrOut = $__trunkrEsc + ']133;D;' + [int](-not $__trunkrOk) + $__trunkrEsc + '\'
  }
  $__trunkrAt = $executionContext.SessionState.Path.CurrentLocation
  if ($__trunkrAt.Provider.Name -eq 'FileSystem') {
    $__trunkrPath = $__trunkrAt.ProviderPath -replace '%', '%25' -replace '\\', '/'
    $__trunkrOut += $__trunkrEsc + ']7;file:///' + $__trunkrPath + $__trunkrEsc + '\'
  }
  $__trunkrOut + $__trunkrEsc + ']133;A' + $__trunkrEsc + '\' + $__trunkrOwn
}"#;

/// cmd's folder report in front of a prompt: `$P` is the folder, which cmd cannot escape. A `%`
/// in it is read as an escape: such a folder reports nothing (the badge stays where it was) or,
/// rarely, another folder that exists.
const CMD_REPORT: &str = r"$E]7;file:///$P$E\";
/// That a prompt begins. How the last command ended is nothing cmd can say there.
const CMD_MARK: &str = r"$E]133;A$E\";

/// cmd's `PROMPT` (#1036): the report and the mark, then the user's own prompt (cmd's default
/// `$P$G` without one). One the app inherited from a pane of its own keeps a single report.
pub fn cmd_prompt(own: Option<&str>) -> String {
    let bare = |p: &'_ str, part: &str| p.strip_prefix(part).unwrap_or(p).to_owned();
    let own = own.map(|p| bare(&bare(p, CMD_REPORT), CMD_MARK)).filter(|p| !p.is_empty());
    format!("{CMD_REPORT}{CMD_MARK}{}", own.as_deref().unwrap_or("$P$G"))
}

/// `script` as `-EncodedCommand` takes it: UTF-16LE in base64.
pub fn powershell_encoded(script: &str) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            let c = if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' };
            out.push(c as char);
        }
    }
    out
}

fn in_box(kind: ShellKind, env: &ShellEnv) -> PathBuf {
    let in_system32 = match kind {
        ShellKind::Cmd => "cmd.exe",
        ShellKind::Wsl => "wsl.exe",
        _ => "WindowsPowerShell\\v1.0\\powershell.exe",
    };
    match env.system_root.map(str::trim).filter(|root| !root.is_empty()) {
        Some(root) => system32(root, in_system32),
        // Real Windows always sets SystemRoot. Without it, ask PATH before assuming C:.
        None => (env.which)(kind.as_str()).unwrap_or_else(|| system32("C:\\Windows", in_system32)),
    }
}

/// `file` in the System32 folder of Windows folder `root` (`%SystemRoot%`).
pub fn system32(root: &str, file: &str) -> PathBuf {
    let root = root.replace('/', "\\");
    format!("{}\\System32\\{file}", root.trim_end_matches('\\')).into()
}

/// Where `cmd` is on `path` (a `PATH` value), as `where` or `which` finds it — except that only
/// absolute folders count: an empty or relative entry means the current directory, the very thing
/// the absolute shell paths keep out. On Windows each extension of `pathext` is tried in turn
/// (`.COM;.EXE;.BAT;.CMD` when unset). `exists` says whether a candidate is a program.
pub fn find_in_path(
    cmd: &str,
    path: &str,
    pathext: Option<&str>,
    windows: bool,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let extensions: Vec<&str> = if windows {
        let listed = pathext.unwrap_or(".COM;.EXE;.BAT;.CMD").split(';').filter(|e| !e.is_empty());
        let listed: Vec<&str> = listed.collect();
        // A name typed with one of them (`npx.cmd`) is looked for as it is, as Windows does.
        let typed = |ext: &&str| {
            let at = cmd.len().checked_sub(ext.len()).filter(|&at| at > 0);
            at.and_then(|at| cmd.get(at..)).is_some_and(|tail| tail.eq_ignore_ascii_case(ext))
        };
        if listed.iter().any(typed) { vec![""] } else { listed }
    } else {
        vec![""]
    };
    let separator = if windows { ';' } else { ':' };
    path.split(separator)
        .map(|dir| if windows { dir.trim_matches('"') } else { dir })
        .filter(|dir| is_absolute(dir, windows))
        .flat_map(|dir| {
            extensions.iter().map(move |ext| {
                if windows {
                    PathBuf::from(format!("{}\\{cmd}{ext}", dir.trim_end_matches('\\')))
                } else {
                    PathBuf::from(format!("{}/{cmd}", dir.trim_end_matches('/')))
                }
            })
        })
        .find(|candidate| exists(candidate))
}

fn is_absolute(dir: &str, windows: bool) -> bool {
    if !windows {
        return dir.starts_with('/');
    }
    let bytes = dir.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || dir.starts_with("\\\\")
}

/// How long a command that was not found stays not found.
pub const WHICH_MISS_TTL: Duration = Duration::from_secs(60);

/// A command lookup that remembers: a hit for the session, a miss for [`WHICH_MISS_TTL`] — long
/// enough that a workspace of panes on a machine without pwsh does not search `PATH` once per pane
/// (an unreachable network folder on it makes every search slow), short enough that pwsh installed
/// meanwhile is found without a restart.
pub struct CachedWhich<F> {
    lookup: F,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    hits: HashMap<String, PathBuf>,
    missed_at: HashMap<String, Instant>,
}

impl<F: Fn(&str) -> Option<PathBuf>> CachedWhich<F> {
    pub fn new(lookup: F) -> Self {
        Self { lookup, seen: Mutex::new(Seen::default()) }
    }

    pub fn get(&self, cmd: &str, now: impl Fn() -> Instant) -> Option<PathBuf> {
        {
            let seen = self.seen.lock().unwrap();
            if let Some(hit) = seen.hits.get(cmd) {
                return Some(hit.clone());
            }
            if seen.missed_at.get(cmd).is_some_and(|at| now().duration_since(*at) < WHICH_MISS_TTL)
            {
                return None;
            }
        }
        // Not under the lock: a slow search must not hold up a lookup of something else.
        let found = (self.lookup)(cmd);
        let mut seen = self.seen.lock().unwrap();
        match &found {
            Some(path) => {
                seen.hits.insert(cmd.to_owned(), path.clone());
            }
            // Stamped after the search, so a slow one does not eat into the time.
            None => {
                seen.missed_at.insert(cmd.to_owned(), now());
            }
        }
        found
    }
}

/// The run-on-open command of a pane: its own when it has one, else its workspace's, else the
/// global one. Blank counts as none.
pub fn resolve_start_command(
    pane: Option<&str>,
    workspace: Option<&str>,
    global: Option<&str>,
) -> Option<String> {
    if let Some(own) = pane.filter(|own| !own.trim().is_empty()) {
        return Some(own.to_owned());
    }
    [workspace, global].into_iter().flatten().map(str::trim).find(|c| !c.is_empty()).map(Into::into)
}

/// The lines a run-on-open command types, in order, each followed by Enter: one command per
/// line, blank lines and surrounding whitespace dropped (`startCommandLines`).
pub fn start_command_lines(cmd: Option<&str>) -> Vec<String> {
    cmd.unwrap_or_default()
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(Into::into)
        .collect()
}

/// The folder a shell starts in: the asked-for one if it is a folder here, else `home`. A synced
/// workspace carries another device's paths, and a start in a folder that is not there fails late
/// and quietly.
pub fn resolve_spawn_cwd(
    cwd: Option<&Path>,
    is_dir: impl Fn(&Path) -> bool,
    home: &Path,
) -> PathBuf {
    match cwd {
        Some(cwd) if !cwd.as_os_str().is_empty() && is_dir(cwd) => cwd.to_path_buf(),
        _ => home.to_path_buf(),
    }
}

/// What of `settings.pulse` reaches a pane's environment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pulse {
    pub enabled: bool,
}

/// The environment a pane's shell gets on top of the app's own: `Some` sets a variable, `None`
/// removes it. The pane variables this pane does not set are removed: the app itself may have been
/// started from a Trunkr pane, and that pane's id and queue folder must not reach a pane here (the
/// hook would take that pane's queued prompts). So are the former app's ([`names::OLD_VARS`]):
/// with them its hook and ours would take the pane for one of its own. `queue_dir` gives the pane's
/// prompt-queue folder, asked only while Pulse is on.
pub fn pane_env(
    pane_id: &str,
    pulse: Pulse,
    queue_dir: impl FnOnce(&str) -> Option<PathBuf>,
) -> Vec<(String, Option<String>)> {
    let on = |set: bool| set.then(|| "1".to_owned());
    let queue = if pulse.enabled { queue_dir(pane_id) } else { None };
    let mut env: Vec<(String, Option<String>)> =
        names::OLD_VARS.map(|key| (key.to_owned(), None)).into();
    env.extend([
        // Programs like Claude Code pick their colours and drawing from these.
        ("TERM".into(), Some("xterm-256color".into())),
        ("COLORTERM".into(), Some("truecolor".into())),
        // cmd.exe runs a bare command name from the current folder before PATH, and a folder the
        // user merely opens is untrusted: a `claude.bat` in it would run instead of the real one —
        // typed by the run-on-open command, no click needed. This turns that off, for whatever is
        // typed later too. Of the shells only cmd looks in the current folder; Windows' own lookups
        // (`NeedCurrentDirectoryForExePath`) honour it as well.
        ("NoDefaultCurrentDirectoryInExePath".into(), Some("1".into())),
        // An AppImage's runtime exports the image's path here, and zsh hands that to every
        // command as its argv[0]: `xzcat` stops decompressing, a rustup proxy loses its name.
        ("ARGV0".into(), None),
        (names::PANE_VAR.into(), Some("1".into())),
        (names::PANE_ID_VAR.into(), Some(pane_id.into())),
        // The account's plan limits come with the status.
        (names::USAGE_VAR.into(), on(pulse.enabled)),
        // Only ever removed: nothing here reads the paths the hook would then report.
        (names::FILE_MENTIONS_VAR.into(), None),
        (names::QUEUE_DIR_VAR.into(), queue.map(|dir| dir.to_string_lossy().into_owned())),
    ]);
    env
}

/// Whether an inherited `CLAUDE_CONFIG_DIR` must be dropped: when it lies inside Trunkr's own
/// `claude-profiles` folder (the folder itself included), it is one pane's Claude account, handed
/// down because the app was started from that pane — every pane here would log in as it. A folder
/// of the user's own, anywhere else, stays. `dir` is taken as absolute (the caller makes it so);
/// `..` counts.
pub fn scrub_claude_dir(dir: Option<&str>, profiles_root: &Path) -> bool {
    let Some(dir) = dir.map(str::trim).filter(|d| !d.is_empty()) else { return false };
    // Component-wise: a sibling like `claude-profiles-backup` is not inside.
    lexical(Path::new(dir)).starts_with(lexical(profiles_root))
}

/// `path` with `.` and `..` worked out on the text, as Node's `path.resolve` does.
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A pane's own picks — a leaf's `shell`, `startCommand`, `cwd` and `accountId`. An unset shell,
/// command or folder means "as the workspace or the settings say".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneLaunch {
    pub shell: Option<String>,
    pub start_command: Option<String>,
    pub cwd: Option<PathBuf>,
    /// The Claude account it runs under, a `claudeAccounts` id; `None` is System. A new pane gets
    /// the default account when it is made, never later: a restored System pane stays System.
    pub account: Option<String>,
    /// The leaf's `ssh` as it stands (an `SshRef`, read at the spawn by
    /// [`crate::ssh::SshRef::from_json`]): the pane runs the system ssh, not a shell. Kept raw so
    /// a shape this app cannot read refuses instead of opening a local shell.
    pub ssh: Option<serde_json::Value>,
    /// Its tmux session id (`sshSession`), made once for every ssh pane and kept with the leaf.
    pub ssh_session: Option<String>,
    /// The folder on the server the pane runs in (`sshFolder`), in tmux whatever the profile says.
    /// Raw as well: a path that cannot be one refuses ([`crate::ssh::spawn_refusal`]).
    pub ssh_folder: Option<String>,
    /// Its agent shows as a chat, not in a terminal. An older version ignores it and types the
    /// start command as ever.
    pub chat: bool,
    /// A tab's level only: the ids of all entries of its project, the first one leading; none
    /// for a tab outside every project. What of the Library its agents get goes by them
    /// ([`crate::library_scope::Scope::in_project`]).
    pub project: Vec<String>,
    /// A tab's level only: the project's note, for a pane on a server to put there.
    pub note: Option<crate::workspace_about::There>,
}

impl PaneLaunch {
    /// A pane in the folder `at` of a server.
    pub fn on_server(at: &ServerPlace) -> PaneLaunch {
        PaneLaunch {
            ssh: Some(serde_json::json!({"kind": "profile", "id": at.profile})),
            ssh_folder: Some(at.folder.clone()),
            ..PaneLaunch::default()
        }
    }

    /// The folder of a server this pane runs in; `None` for any other pane, also an SSH pane that
    /// starts where the login puts it.
    pub fn server_place(&self) -> Option<ServerPlace> {
        let SshRef::Profile { id } = SshRef::from_json(self.ssh.as_ref()?)? else { return None };
        ServerPlace::new(&id, self.ssh_folder.as_deref()?)
    }

    /// The pane a split opens beside this one: in the same folder, with the same shell and account.
    /// The run-on-open command is this pane's own and stays with it, and so does its SSH target: a
    /// split never opens a connection the user did not ask for.
    pub fn split(&self) -> PaneLaunch {
        PaneLaunch {
            start_command: None,
            ssh: None,
            ssh_session: None,
            ssh_folder: None,
            chat: false,
            ..self.clone()
        }
    }

    /// A leaf's own picks: a blank `startCommand`, an empty `shell` or `cwd` and a field that is no
    /// string are no pick.
    pub fn of_leaf(leaf: &serde_json::Value) -> PaneLaunch {
        let text = |key: &str| leaf.get(key).and_then(serde_json::Value::as_str);
        PaneLaunch {
            shell: text("shell").filter(|s| !s.is_empty()).map(Into::into),
            start_command: text("startCommand").filter(|s| !s.trim().is_empty()).map(Into::into),
            cwd: text("cwd").filter(|s| !s.is_empty()).map(PathBuf::from),
            account: text("accountId").filter(|s| !s.is_empty()).map(Into::into),
            // Any value JavaScript takes for true (`if (req.ssh)`) is a target.
            ssh: leaf.get("ssh").filter(|v| js_truthy(v)).cloned(),
            ssh_session: text("sshSession").filter(|s| !s.is_empty()).map(Into::into),
            ssh_folder: text("sshFolder").filter(|s| !s.is_empty()).map(Into::into),
            chat: leaf.get("chat").and_then(serde_json::Value::as_bool) == Some(true),
            // The tab's, never a leaf's.
            project: Vec::new(),
            note: None,
        }
    }

    /// The fields a leaf carries for these picks, for [`crate::tree::set_leaf_meta`]: `accountId`,
    /// `ssh`, `sshSession`, `sshFolder`, `startCommand`, `shell` and `chat` when set (the folder here is
    /// the leaf's `cwd`, which a patch never moves).
    pub fn leaf_meta(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut meta = serde_json::Map::new();
        if let Some(account) = &self.account {
            meta.insert("accountId".into(), account.clone().into());
        }
        if let Some(ssh) = &self.ssh {
            meta.insert("ssh".into(), ssh.clone());
        }
        if let Some(session) = &self.ssh_session {
            meta.insert("sshSession".into(), session.clone().into());
        }
        if let Some(folder) = &self.ssh_folder {
            meta.insert("sshFolder".into(), folder.clone().into());
        }
        if let Some(command) = &self.start_command {
            meta.insert("startCommand".into(), command.clone().into());
        }
        if let Some(shell) = &self.shell {
            meta.insert("shell".into(), shell.clone().into());
        }
        if self.chat {
            meta.insert("chat".into(), true.into());
        }
        meta
    }
}

/// The shells a picker offers on this platform, with their names.
pub fn shell_options(windows: bool) -> &'static [(ShellKind, &'static str)] {
    if windows {
        &[
            (ShellKind::System, "System default"),
            (ShellKind::Pwsh, "PowerShell 7 (pwsh)"),
            (ShellKind::Powershell, "Windows PowerShell"),
            (ShellKind::Cmd, "Command Prompt (cmd)"),
            (ShellKind::Wsl, "WSL"),
        ]
    } else {
        &[
            (ShellKind::System, "System default ($SHELL)"),
            (ShellKind::Zsh, "zsh"),
            (ShellKind::Bash, "bash"),
            (ShellKind::Sh, "sh"),
            (ShellKind::Fish, "fish"),
        ]
    }
}

/// Whether the shell `kind` is on this machine; `is_program` says whether a file is one. The
/// system's own always counts: what stands in for it runs. One that is not here runs as another,
/// pwsh as Windows PowerShell ([`resolve_shell`]).
pub fn shell_is_here(kind: ShellKind, env: &ShellEnv, is_program: impl Fn(&Path) -> bool) -> bool {
    match kind {
        ShellKind::System => true,
        // Its file is the lookup's, which takes a Store install's alias too.
        ShellKind::Pwsh => env.windows && (env.which)("pwsh").is_some(),
        _ => {
            let of_this_os = shell_options(env.windows).iter().any(|(k, _)| *k == kind);
            of_this_os && is_program(&resolve_shell(kind, env).file)
        }
    }
}

/// A shell's name where it is picked or named but not on this machine.
pub fn missing_shell(name: &str) -> String {
    format!("{name}, not found")
}

/// The shells a picker offers on this machine, with their names: those that are `here`, and the
/// one that is picked, which says so when it is not.
pub fn shells_offered(
    current: Option<&str>,
    windows: bool,
    here: impl Fn(ShellKind) -> bool,
) -> Vec<(String, String)> {
    let options = shell_options(windows);
    let foreign = current.filter(|c| !options.iter().any(|(kind, _)| kind.as_str() == *c));
    let foreign = foreign.map(|kind| (kind.to_owned(), missing_shell(kind)));
    let known = options.iter().filter_map(|&(kind, label)| {
        let name = kind.as_str();
        if here(kind) {
            return Some((name.to_owned(), label.to_owned()));
        }
        (current == Some(name)).then(|| (name.to_owned(), missing_shell(label)))
    });
    foreign.into_iter().chain(known).collect()
}

/// What a shell is called here; one from another OS (a synced `wsl` on a Mac) by its raw name.
pub fn shell_label(kind: &str, windows: bool) -> String {
    let named = shell_options(windows).iter().find(|(k, _)| k.as_str() == kind);
    named.map_or(kind, |(_, label)| *label).to_string()
}

/// A shell picker's rows (`shellChoices`): the one the next level up decides on (`None`), called
/// `unset`, then those of [`shells_offered`]. The system's own is only there while it is picked:
/// beside `unset` it would be a second default. `(kind, name, current)`.
pub fn shell_choices(
    current: Option<&str>,
    unset: String,
    offered: Vec<(String, String)>,
) -> Vec<(Option<String>, String, bool)> {
    let system = ShellKind::System.as_str();
    let mut rows = vec![(None, unset, current.is_none())];
    for (kind, label) in offered {
        let picked = current == Some(&*kind);
        if kind != system || picked {
            rows.push((Some(kind), label, picked));
        }
    }
    rows
}

/// The question before a pane restarts with another shell (`shellSwitchConfirm`): title, body,
/// confirm label. `kind` `None` is the one from Settings; `ends`: what stops with it, if anything.
pub fn shell_switch_confirm(
    kind: Option<&str>,
    windows: bool,
    ends: &str,
) -> (String, String, String) {
    let name = match kind {
        Some(kind) => format!("\u{201c}{}\u{201d}", shell_label(kind, windows)),
        None => "the shell from Settings".into(),
    };
    let body = format!("This restarts the terminal with {name}. {ends}");
    ("Switch shell".into(), body.trim_end().into(), "Restart terminal".into())
}

/// What was typed at a prompt, of its whole line `C:\\code> npm test`: what follows the prompt's
/// sign, and nothing where there is none.
pub fn typed_at(line: &str) -> &str {
    let signs = [">", "$ ", "# ", "% ", "\u{276f} "];
    let after = signs.iter().filter_map(|sign| Some(line.find(sign)? + sign.len())).min();
    after.map_or("", |at| line[at..].trim())
}

/// The same for a title: the line itself where nothing was typed.
pub fn command_of(line: &str) -> &str {
    let command = typed_at(line);
    if command.is_empty() { line.trim() } else { command }
}

/// How the screen of a terminal is emptied, the line of its prompt going to the top and all of the
/// text into the scrollback. On Windows a console stands between the program and the terminal, with
/// rows of its own that a prompt is drawn on: what clears it must know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clear {
    /// Ctrl+L: the shell does it, and draws its prompt anew.
    CtrlL,
    /// The command `cls`, for cmd, which has no key for it. What was typed is typed again.
    Cls,
    /// The rows go, the program hears nothing of it.
    Rows,
}

/// Where the cursor of a terminal is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorAt {
    /// At the very start of a line: a program that prints lines, and nobody at a prompt.
    pub line_start: bool,
    /// How many rows above the cursor's line a prompt begins that the shell marked, if near.
    pub prompt: Option<i32>,
}

/// How the terminal that runs `program` is cleared now, `None` where nothing would do it well: a
/// program in the middle of a line that is no prompt we know keeps its rows. `remote`: the program
/// is a login to another computer; `rows`: the console can clear its rows ([`Clear::Rows`]).
pub fn clear_by(
    windows: bool,
    program: Option<&Path>,
    remote: bool,
    rows: bool,
    at: CursorAt,
) -> Option<Clear> {
    if !windows || at.line_start {
        return rows.then_some(Clear::Rows);
    }
    let name = program.and_then(Path::file_stem).map(|name| name.to_string_lossy().to_lowercase());
    match name.as_deref() {
        Some("powershell" | "pwsh") if !remote => at.prompt.map(|_| Clear::CtrlL),
        // Its prompt may have several rows, but then it is not surely one.
        Some("cmd") if !remote => at.prompt.filter(|up| *up == 0).map(|_| Clear::Cls),
        // A shell of Linux or macOS, which all take the key at their prompt.
        Some("wsl" | "bash" | "zsh" | "fish" | "sh") => Some(Clear::CtrlL),
        _ => remote.then_some(Clear::CtrlL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_read_off_its_prompts_line() {
        for (line, command) in [
            ("PS C:\\my code> git log > out.txt", "git log > out.txt"),
            ("C:\\code>dir", "dir"),
            ("mara@till:~/box$ echo '5 > 3 $ 2'", "echo '5 > 3 $ 2'"),
            ("~/box \u{276f} npm test", "npm test"),
            ("C:\\code> ", "C:\\code>"),
            ("mysql", "mysql"),
        ] {
            assert_eq!(command_of(line), command);
        }
        assert_eq!((typed_at("C:\\code> "), typed_at("mysql")), ("", ""));
    }

    #[test]
    fn a_screen_is_cleared_as_its_program_takes_it() {
        let by = |windows, program: &str, remote, line_start, prompt| {
            clear_by(
                windows,
                Some(Path::new(program)),
                remote,
                true,
                CursorAt { line_start, prompt },
            )
        };
        // Lines run through, whoever prints them.
        for program in ["cmd.exe", "powershell.exe", "node.exe"] {
            assert_eq!(by(true, program, false, true, Some(1)), Some(Clear::Rows), "{program}");
        }
        let at = CursorAt { line_start: true, prompt: None };
        assert_eq!(clear_by(true, None, false, false, at), None, "a console that cannot");
        // At a prompt each shell in its own way; in the middle of another program's line none.
        assert_eq!(by(true, "powershell.exe", false, false, Some(1)), Some(Clear::CtrlL));
        assert_eq!(by(true, "powershell.exe", false, false, None), None);
        assert_eq!(by(true, "CMD.EXE", false, false, Some(0)), Some(Clear::Cls));
        assert_eq!(by(true, "cmd.exe", false, false, Some(2)), None);
        assert_eq!(by(true, "wsl.exe", false, false, None), Some(Clear::CtrlL));
        assert_eq!(by(true, "cmd.exe", true, false, None), Some(Clear::CtrlL), "a server");
        // No console in between: the rows are the terminal's own.
        assert_eq!(by(false, "/bin/zsh", false, false, None), Some(Clear::Rows));
    }

    #[test]
    fn a_shell_switch_names_the_shell_or_the_default() {
        let (title, body, ok) = shell_switch_confirm(Some("pwsh"), true, "npm run dev stops.");
        assert_eq!((&*title, &*ok), ("Switch shell", "Restart terminal"));
        assert_eq!(
            body,
            "This restarts the terminal with \u{201c}PowerShell 7 (pwsh)\u{201d}. npm run dev stops."
        );
        let (_, body, _) = shell_switch_confirm(None, false, "");
        assert_eq!(body, "This restarts the terminal with the shell from Settings.");
    }

    #[test]
    fn shell_choices_lead_with_the_settings_and_keep_a_foreign_pick() {
        let shell_choices = |current, windows| {
            let offered = shells_offered(current, windows, |_| true);
            shell_choices(current, "As in Settings".into(), offered)
        };
        let names = |c: Vec<(Option<String>, String, bool)>| -> Vec<(String, bool)> {
            c.into_iter().map(|(_, n, cur)| (n, cur)).collect()
        };
        let none = names(shell_choices(None, true));
        assert_eq!(none[0], ("As in Settings".to_string(), true));
        assert_eq!(none.len(), 5, "a second default beside it");
        let system = names(shell_choices(Some("system"), true));
        assert_eq!(system[1], ("System default".to_string(), true), "what is picked is there");
        let cmd = names(shell_choices(Some("cmd"), true));
        assert_eq!(
            cmd.iter().filter(|(_, c)| *c).collect::<Vec<_>>(),
            [&("Command Prompt (cmd)".to_string(), true)]
        );
        let foreign = names(shell_choices(Some("zsh"), true));
        assert_eq!(foreign[1], ("zsh, not found".to_string(), true));
        assert_eq!(shell_label("wsl", true), "WSL");
        assert_eq!(shell_label("wsl", false), "wsl");
    }

    /// PowerShell 7 was offered on a PC without it and started Windows PowerShell without a word.
    #[test]
    fn a_shell_that_is_not_there_is_not_offered_and_a_picked_one_says_so() {
        let offered = |current, windows, found: &'static [&'static str]| -> Vec<String> {
            let which =
                |cmd: &str| found.contains(&cmd).then(|| PathBuf::from(format!("/found/{cmd}")));
            let env = env(windows, &which, Some("C:\\Windows"), None);
            let is_program = |file: &Path| {
                let file = file.to_string_lossy();
                file.starts_with("/found/") || found.iter().any(|name| file.ends_with(name))
            };
            let rows =
                shells_offered(current, windows, |kind| shell_is_here(kind, &env, is_program));
            rows.into_iter().map(|(_, name)| name).collect()
        };
        let in_box: &[&str] = &["cmd.exe", "powershell.exe"];
        let there = ["System default", "Windows PowerShell", "Command Prompt (cmd)"];
        assert_eq!(offered(None, true, in_box), there);
        assert_eq!(
            offered(Some("pwsh"), true, in_box),
            [there[0], "PowerShell 7 (pwsh), not found", there[1], there[2]]
        );
        let all: &[&str] = &["cmd.exe", "powershell.exe", "wsl.exe", "pwsh"];
        assert_eq!(offered(Some("pwsh"), true, all).len(), 5);
        assert!(offered(Some("pwsh"), true, all).iter().all(|name| !name.contains("not found")));
        // Found on `PATH`, or where each has its usual place.
        assert_eq!(
            offered(Some("fish"), false, &["zsh", "/bin/sh"]),
            ["System default ($SHELL)", "zsh", "sh", "fish, not found"]
        );
    }
    use std::cell::Cell;

    fn env<'a>(
        windows: bool,
        which: &'a dyn Fn(&str) -> Option<PathBuf>,
        system_root: Option<&'a str>,
        shell_env: Option<&'a str>,
    ) -> ShellEnv<'a> {
        ShellEnv { windows, shell_env, system_root, prompt: None, which }
    }

    fn file(spec: ShellSpec) -> String {
        spec.file.to_string_lossy().into_owned()
    }

    #[test]
    fn every_config_name_parses_and_nothing_else_does() {
        for kind in ShellKind::ALL {
            assert_eq!(ShellKind::parse(kind.as_str()), Some(kind));
        }
        for junk in ["", "tcsh", "PWSH", " cmd", "System"] {
            assert_eq!(ShellKind::parse(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn the_pane_beats_the_workspace_beats_the_settings() {
        use ShellKind::*;
        assert_eq!(spawn_shell_kind(Some("cmd"), Some("wsl"), Pwsh), Cmd);
        assert_eq!(spawn_shell_kind(None, Some("wsl"), Pwsh), Wsl);
        assert_eq!(spawn_shell_kind(None, None, Pwsh), Pwsh);
    }

    #[test]
    fn an_unknown_pick_falls_to_the_settings_not_to_the_next_level() {
        use ShellKind::*;
        assert_eq!(spawn_shell_kind(Some("tcsh"), Some("wsl"), Pwsh), Pwsh);
        assert_eq!(spawn_shell_kind(Some(""), Some("wsl"), Pwsh), Pwsh);
        assert_eq!(spawn_shell_kind(None, Some("tcsh"), Cmd), Cmd);
    }

    #[test]
    fn windows_in_box_shells_come_from_system_root_never_from_path() {
        let which = |_: &str| Some(PathBuf::from("C:\\planted\\x.exe"));
        let e = env(true, &which, Some("C:\\WINDOWS"), None);
        assert_eq!(file(resolve_shell(ShellKind::Cmd, &e)), "C:\\WINDOWS\\System32\\cmd.exe");
        assert_eq!(file(resolve_shell(ShellKind::Wsl, &e)), "C:\\WINDOWS\\System32\\wsl.exe");
        assert_eq!(
            file(resolve_shell(ShellKind::Powershell, &e)),
            "C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        );
        assert!(resolve_shell(ShellKind::Cmd, &e).args.is_empty());
        // A root with a trailing separator or forward slashes still makes one clean path.
        let e = env(true, &which, Some(" D:/Win/ "), None);
        assert_eq!(file(resolve_shell(ShellKind::Cmd, &e)), "D:\\Win\\System32\\cmd.exe");
    }

    #[test]
    fn windows_prompts_report_the_folder() {
        let which = |_: &str| None;
        let e = env(true, &which, Some("C:\\WINDOWS"), None);
        // cmd: the report in front of cmd's default prompt, or of the user's own.
        let cmd = resolve_shell(ShellKind::Cmd, &e);
        let prompt = r"$E]7;file:///$P$E\$E]133;A$E\$P$G".to_owned();
        assert_eq!(cmd.env, [("PROMPT".to_owned(), prompt)]);
        assert_eq!(cmd_prompt(Some("[me]$G")), r"$E]7;file:///$P$E\$E]133;A$E\[me]$G");
        // From a pane of an older version of the app, which had no mark.
        assert_eq!(cmd_prompt(Some(r"$E]7;file:///$P$E\[me]$G")), cmd_prompt(Some("[me]$G")));
        // Inherited from a pane of this app: one report, not two.
        assert_eq!(cmd_prompt(Some(&cmd_prompt(Some("[me]$G")))), cmd_prompt(Some("[me]$G")));
        assert_eq!(cmd_prompt(Some(&cmd_prompt(None))), cmd_prompt(None));
        // PowerShell and pwsh: the prompt wrapped after the profile; WSL untouched.
        for kind in [ShellKind::Powershell, ShellKind::Pwsh, ShellKind::System] {
            let spec = resolve_shell(kind, &e);
            assert_eq!(spec.args[..2], ["-NoExit", "-EncodedCommand"], "{kind:?}");
            assert_eq!(spec.args[2], powershell_encoded(POWERSHELL_REPORT));
            assert!(spec.env.is_empty());
        }
        let wsl = resolve_shell(ShellKind::Wsl, &e);
        assert!(wsl.args.is_empty() && wsl.env.is_empty());
        // Unix shells are asked through the OS instead.
        let e = env(false, &which, None, Some("/bin/zsh"));
        assert!(resolve_shell(ShellKind::System, &e).env.is_empty());
    }

    #[test]
    fn a_command_runs_once_in_the_shell_a_pane_has() {
        let run = |file: &str| {
            once(&ShellSpec { file: file.into(), args: Vec::new(), env: Vec::new() }, "npm ci")
        };
        let cmd = run("C:\\Windows\\System32\\cmd.exe");
        assert_eq!((cmd.args.len(), cmd.raw.as_deref()), (0, Some("/s /c \"npm ci\"")));
        let pwsh = run("C:\\Program Files\\PowerShell\\7\\pwsh.exe");
        assert_eq!(pwsh.args[..3], ["-NoLogo", "-NonInteractive", "-Command"]);
        assert!(pwsh.args[3].starts_with("npm ci\n") && pwsh.raw.is_none());
        assert_eq!(run("/bin/zsh").args, ["-l", "-i", "-c", "npm ci"]);
        assert_eq!(run("/bin/sh").args, ["-l", "-c", "npm ci"]);
        assert_eq!(run("C:\\Windows\\System32\\wsl.exe").args[..2], ["-e", "bash"]);
    }

    #[test]
    fn encoded_commands_are_utf16_base64() {
        // What `[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($s))` gives.
        assert_eq!(powershell_encoded("dir"), "ZABpAHIA");
        assert_eq!(powershell_encoded("ab"), "YQBiAA==");
        assert_eq!(powershell_encoded("\u{e4}"), "5AA=");
        assert_eq!(powershell_encoded(""), "");
    }

    #[test]
    fn without_system_root_path_is_asked_before_c_is_assumed() {
        let which =
            |cmd: &str| (cmd == "cmd").then(|| PathBuf::from("E:\\Windows\\System32\\cmd.exe"));
        let e = env(true, &which, Some("  "), None);
        assert_eq!(file(resolve_shell(ShellKind::Cmd, &e)), "E:\\Windows\\System32\\cmd.exe");
        assert_eq!(file(resolve_shell(ShellKind::Wsl, &e)), "C:\\Windows\\System32\\wsl.exe");
    }

    #[test]
    fn pwsh_system_and_unix_kinds_on_windows_take_pwsh_else_windows_powershell() {
        let found = |cmd: &str| (cmd == "pwsh").then(|| PathBuf::from("C:\\PS\\7\\pwsh.exe"));
        let missing = |_: &str| None;
        for kind in [ShellKind::Pwsh, ShellKind::System, ShellKind::Zsh, ShellKind::Fish] {
            let e = env(true, &found, Some("C:\\Windows"), None);
            assert_eq!(file(resolve_shell(kind, &e)), "C:\\PS\\7\\pwsh.exe", "{kind:?}");
            let e = env(true, &missing, Some("C:\\Windows"), None);
            assert_eq!(
                file(resolve_shell(kind, &e)),
                "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                "{kind:?}"
            );
        }
    }

    #[test]
    fn unix_shells_are_login_shells_from_path_else_their_usual_place() {
        let found = |cmd: &str| Some(PathBuf::from(format!("/opt/bin/{cmd}")));
        let missing = |_: &str| None;
        let e = env(false, &found, None, Some("/bin/bash"));
        assert_eq!(resolve_shell(ShellKind::Fish, &e).file, PathBuf::from("/opt/bin/fish"));
        assert_eq!(resolve_shell(ShellKind::Fish, &e).args, ["-l"]);
        let e = env(false, &missing, None, None);
        for (kind, at) in [
            (ShellKind::Zsh, "/bin/zsh"),
            (ShellKind::Bash, "/bin/bash"),
            (ShellKind::Sh, "/bin/sh"),
            (ShellKind::Fish, "/usr/bin/fish"),
        ] {
            assert_eq!(resolve_shell(kind, &e).file, PathBuf::from(at));
        }
    }

    #[test]
    fn unix_system_is_an_absolute_shell_env_else_a_shell_that_is_there() {
        let found = |cmd: &str| Some(PathBuf::from(format!("/opt/bin/{cmd}")));
        let missing = |_: &str| None;
        for kind in [ShellKind::System, ShellKind::Cmd, ShellKind::Pwsh] {
            let e = env(false, &found, None, Some("/usr/bin/fish"));
            assert_eq!(resolve_shell(kind, &e).file, PathBuf::from("/usr/bin/fish"));
            assert_eq!(resolve_shell(kind, &e).args, ["-l"]);
        }
        // A relative $SHELL is not taken.
        let e = env(false, &found, None, Some("fish"));
        assert_eq!(resolve_shell(ShellKind::System, &e).file, PathBuf::from("/opt/bin/zsh"));
        // Many a Linux has no zsh.
        let bash = |cmd: &str| (cmd == "bash").then(|| PathBuf::from("/usr/bin/bash"));
        let e = env(false, &bash, None, None);
        assert_eq!(resolve_shell(ShellKind::System, &e).file, PathBuf::from("/usr/bin/bash"));
        let e = env(false, &missing, None, None);
        assert_eq!(resolve_shell(ShellKind::System, &e).file, PathBuf::from("/bin/sh"));
    }

    #[test]
    fn path_search_skips_relative_entries_and_tries_each_extension() {
        let exists = |p: &Path| {
            matches!(
                p.to_str().unwrap(),
                "pwsh.EXE"
                    | ".\\pwsh.EXE"
                    | "C:\\B\\pwsh.CMD"
                    | "C:\\B\\pwsh.EXE"
                    | "C:\\C\\pwsh.EXE"
            )
        };
        let path = ";.;bin;C:\\A\\;\"C:\\B\";C:\\C";
        let found = find_in_path("pwsh", path, Some(".EXE;.CMD"), true, exists);
        // C:\B has two; the first extension in PATHEXT order wins.
        assert_eq!(found, Some(PathBuf::from("C:\\B\\pwsh.EXE")));
        // Default PATHEXT: .COM;.EXE;.BAT;.CMD.
        let exists = |p: &Path| p == Path::new("\\\\srv\\tools\\pwsh.BAT");
        assert_eq!(
            find_in_path("pwsh", "\\tools;\\\\srv\\tools", None, true, exists),
            Some(PathBuf::from("\\\\srv\\tools\\pwsh.BAT"))
        );
        // Unix: only absolute folders, no extensions.
        let exists = |p: &Path| p == Path::new("bin/fish") || p == Path::new("/usr/bin/fish");
        assert_eq!(
            find_in_path("fish", "bin::/usr/bin/", None, false, exists),
            Some(PathBuf::from("/usr/bin/fish"))
        );
        assert_eq!(find_in_path("fish", "bin:.", None, false, |_| true), None);
        // A name typed with its extension is looked for as it is, in any case.
        let exists = |p: &Path| p == Path::new("C:\\node\\npx.cmd");
        assert_eq!(
            find_in_path("npx.cmd", "C:\\node", None, true, exists),
            Some(PathBuf::from("C:\\node\\npx.cmd"))
        );
        let exists = |p: &Path| p == Path::new("C:\\py\\Python.EXE");
        let found = find_in_path("Python.EXE", "C:\\py", Some(".EXE;.CMD"), true, exists);
        assert_eq!(found, Some(PathBuf::from("C:\\py\\Python.EXE")));
    }

    #[test]
    fn a_hit_is_kept_a_miss_only_for_a_minute() {
        let calls = Cell::new(0);
        let answer = Cell::new(None::<&str>);
        let which = CachedWhich::new(|_: &str| {
            calls.set(calls.get() + 1);
            answer.get().map(PathBuf::from)
        });
        let t0 = Instant::now();
        assert_eq!(which.get("pwsh", || t0), None);
        answer.set(Some("C:\\pwsh.exe"));
        assert_eq!(which.get("pwsh", || t0 + Duration::from_secs(59)), None);
        assert_eq!(calls.get(), 1);
        assert_eq!(which.get("pwsh", || t0 + WHICH_MISS_TTL), Some("C:\\pwsh.exe".into()));
        assert_eq!(calls.get(), 2);
        answer.set(None);
        assert_eq!(
            which.get("pwsh", || t0 + Duration::from_secs(3600)),
            Some("C:\\pwsh.exe".into())
        );
        assert_eq!(calls.get(), 2);
        // Each command has its own entry.
        assert_eq!(which.get("ssh", || t0), None);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn start_command_pane_beats_workspace_beats_global_and_blank_is_none() {
        let r = resolve_start_command;
        assert_eq!(r(Some("claude"), Some("npm i"), Some("ls")).as_deref(), Some("claude"));
        assert_eq!(r(Some("  \n "), Some(" npm i "), Some("ls")).as_deref(), Some("npm i"));
        assert_eq!(r(None, Some(""), Some(" ls ")).as_deref(), Some("ls"));
        assert_eq!(r(None, None, Some("\t")), None);
        assert_eq!(r(None, None, None), None);
        // The pane's own command is kept as written; its lines are trimmed when typed.
        assert_eq!(r(Some(" a\nb "), None, None).as_deref(), Some(" a\nb "));
    }

    #[test]
    fn a_start_command_types_one_trimmed_line_each() {
        assert_eq!(
            start_command_lines(Some(" cd x \r\n\r\n  npm i\nclaude ")),
            ["cd x", "npm i", "claude"]
        );
        assert!(start_command_lines(Some(" \n\r\n")).is_empty());
        assert!(start_command_lines(None).is_empty());
    }

    #[test]
    fn a_folder_that_is_not_here_starts_in_home() {
        let home = Path::new("/home/u");
        let is_dir = |p: &Path| p == Path::new("/work");
        assert_eq!(resolve_spawn_cwd(Some(Path::new("/work")), is_dir, home), Path::new("/work"));
        assert_eq!(resolve_spawn_cwd(Some(Path::new("/gone")), is_dir, home), home);
        assert_eq!(resolve_spawn_cwd(Some(Path::new("")), |_| true, home), home);
        assert_eq!(resolve_spawn_cwd(None, is_dir, home), home);
    }

    fn get<'a>(env: &'a [(String, Option<String>)], key: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == key).expect(key).1.as_deref()
    }

    #[test]
    fn a_pane_carries_its_id_and_the_terminal_variables() {
        let env = pane_env("pane-3", Pulse::default(), |_| panic!("asked without Pulse"));
        assert_eq!(get(&env, "TERM"), Some("xterm-256color"));
        assert_eq!(get(&env, "COLORTERM"), Some("truecolor"));
        assert_eq!(get(&env, "NoDefaultCurrentDirectoryInExePath"), Some("1"));
        assert_eq!(get(&env, "ARGV0"), None);
        assert_eq!(get(&env, names::PANE_VAR), Some("1"));
        assert_eq!(get(&env, names::PANE_ID_VAR), Some("pane-3"));
        // Pulse off: none of its variables, even if the app inherited them.
        for key in [names::USAGE_VAR, names::FILE_MENTIONS_VAR, names::QUEUE_DIR_VAR] {
            assert_eq!(get(&env, key), None, "{key}");
        }
    }

    /// Whatever the app was started from: no variable of the former app reaches a pane, so its hook
    /// stays silent there, and ours reads its own.
    #[test]
    fn a_pane_gets_no_variable_of_the_former_app() {
        let env = pane_env("pane-1", Pulse { enabled: true }, |_| Some("/q".into()));
        let former = env.iter().filter(|(key, _)| key.starts_with(names::OLD_PANE_VAR));
        let mut removed: Vec<&str> = Vec::new();
        for (key, value) in former {
            assert_eq!(*value, None, "{key}");
            removed.push(key);
        }
        assert_eq!(removed, names::OLD_VARS);
    }

    #[test]
    fn pulse_variables_follow_pulse() {
        let queue = |id: &str| Some(PathBuf::from(format!("/q/{id}")));
        let on = Pulse { enabled: true };
        let env = pane_env("pane-1", on, queue);
        assert_eq!(get(&env, names::USAGE_VAR), Some("1"));
        assert_eq!(get(&env, names::QUEUE_DIR_VAR), Some("/q/pane-1"));
        let env = pane_env("pane-1", Pulse { enabled: false }, queue);
        assert_eq!(get(&env, names::USAGE_VAR), None);
        assert_eq!(get(&env, names::QUEUE_DIR_VAR), None);
        // A queue folder that cannot be had: none.
        let env = pane_env("pane-1", on, |_| None);
        assert_eq!(get(&env, names::QUEUE_DIR_VAR), None);
    }

    #[test]
    fn only_a_claude_dir_inside_the_profiles_is_dropped() {
        let root = Path::new("/h/.trunkr/claude-profiles");
        for inside in [
            "/h/.trunkr/claude-profiles/acc-1",
            "/h/.trunkr/claude-profiles",
            " /h/.trunkr/claude-profiles/a/./b ",
        ] {
            assert!(scrub_claude_dir(Some(inside), root), "{inside:?}");
        }
        for outside in [
            "/h/.trunkr/claude-profiles-backup/x",
            "/h/.trunkr/claude-profiles/../other",
            "/h/.claude",
            "",
            "  ",
        ] {
            assert!(!scrub_claude_dir(Some(outside), root), "{outside:?}");
        }
        assert!(!scrub_claude_dir(None, root));
    }

    #[test]
    fn a_split_keeps_folder_shell_and_account_but_not_the_start_command() {
        let pane = PaneLaunch {
            shell: Some("cmd".into()),
            start_command: Some("claude".into()),
            cwd: Some("C:\\work".into()),
            account: Some("acc-1".into()),
            ssh: Some(serde_json::json!({"kind": "profile", "id": "p"})),
            ssh_session: Some("abcd1234".into()),
            ssh_folder: Some("/srv/api".into()),
            project: Vec::new(),
            note: None,
            chat: true,
        };
        let child = pane.split();
        assert!(!child.chat, "a shell shows as a terminal");
        assert_eq!(child.shell.as_deref(), Some("cmd"));
        assert_eq!(child.account.as_deref(), Some("acc-1"));
        assert_eq!(child.cwd, Some(PathBuf::from("C:\\work")));
        assert_eq!(child.start_command, None);
        // No surprise connection: the new pane is local.
        assert_eq!((child.ssh, child.ssh_session, child.ssh_folder), (None, None, None));
    }

    #[test]
    fn a_leaf_names_its_ssh_target_by_any_true_value() {
        use serde_json::json;
        let of = |v| PaneLaunch::of_leaf(&json!({"ssh": v, "sshSession": "s1"}));
        assert_eq!(
            of(json!({"kind": "profile", "id": "p"})).ssh,
            Some(json!({"kind": "profile", "id": "p"}))
        );
        // A shape nobody reads still is a target: it refuses at the spawn, never runs locally.
        assert_eq!(of(json!("box")).ssh, Some(json!("box")));
        for none in [json!(null), json!(false), json!(""), json!(0)] {
            assert_eq!(of(none.clone()).ssh, None, "{none}");
        }
        assert_eq!(of(json!(null)).ssh_session.as_deref(), Some("s1"));
    }
}
