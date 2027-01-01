//! Every Windows shell a pane can pick starts in a real pty, in the folder asked for, with the
//! pane's environment — built by the app's own rules (`trunkr_core::shell`), not by hand.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use trunkr_core::names;

use trunkr_core::palette::ThemeId;
use trunkr_core::shell::{Pulse, ShellEnv, ShellKind, ShellSpec, pane_env, resolve_shell};
use trunkr_term::{SpawnSpec, Terminal, WindowSize, which};

mod beside;

/// What a pane would run for `kind`: the app's own resolution against this machine.
fn shell(kind: ShellKind) -> ShellSpec {
    let root = std::env::var("SystemRoot").ok();
    let env = ShellEnv {
        windows: true,
        shell_env: None,
        system_root: root.as_deref(),
        prompt: None,
        which: &which,
    };
    resolve_shell(kind, &env)
}

#[test]
fn which_finds_programs_on_path_by_their_extension() {
    let found = which("where").expect("where.exe is on every Windows PATH");
    let name = found.file_name().unwrap().to_string_lossy().to_lowercase();
    assert!(found.is_absolute() && name == "where.exe", "{found:?}");
    assert_eq!(which("no-such-program-12"), None);
}

struct Pane {
    terminal: Terminal,
    _woken: async_channel::Receiver<()>,
}

fn start(shell: ShellSpec, cwd: &Path, pulse: Pulse) -> Pane {
    start_with(shell, cwd, pulse, |_| {})
}

/// `edit` changes the pane's environment, for the counter-checks.
fn start_with(
    shell: ShellSpec,
    cwd: &Path,
    pulse: Pulse,
    edit: impl FnOnce(&mut Vec<(String, Option<String>)>),
) -> Pane {
    let mut env = pane_env("pane-7", pulse, |id| Some(PathBuf::from(format!("Q:\\queue\\{id}"))));
    edit(&mut env);
    env.extend(shell.env.into_iter().map(|(key, value)| (key, Some(value))));
    let spec = SpawnSpec { program: shell.file, args: shell.args, cwd: cwd.to_path_buf(), env };
    let (wake, woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 160, num_lines: 40, cell_width: 8, cell_height: 17 };
    Pane {
        terminal: Terminal::spawn(size, &spec, *ThemeId::Graphite.terminal(), wake, None)
            .expect("spawn"),
        _woken: woken,
    }
}

impl Pane {
    fn type_line(&self, line: &str) {
        self.terminal.input(format!("{line}\r").as_bytes());
    }

    /// The visible screen as text.
    fn screen(&self) -> String {
        let frame = self.terminal.frame();
        let mut out = String::new();
        for row in frame.rows {
            let mut line = String::new();
            for segment in row.segments {
                while line.chars().count() < segment.col {
                    line.push(' ');
                }
                line.push_str(&segment.text);
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    }

    /// Waits until the screen shows `text`; the screen if it does.
    fn wait_for(&self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let screen = self.screen();
            if screen.contains(text) {
                return screen;
            }
            assert!(Instant::now() < deadline, "no {text:?} on the screen:\n{screen}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A folder with a `zzprobe.bat` in it: a bare `zzprobe` in cmd must not run it.
fn folder_with_probe() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zzprobe.bat"), "@echo PROBE-RAN-%~n0\r\n").unwrap();
    dir
}

fn short(dir: &Path) -> String {
    // The shells show the long form of the temp folder (no `RUNNER~1`).
    std::fs::canonicalize(dir).unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned()
}

#[test]
fn cmd_starts_in_the_folder_with_the_pane_variables_and_never_runs_from_it() {
    let dir = folder_with_probe();
    let spec = shell(ShellKind::Cmd);
    assert!(spec.file.ends_with("System32\\cmd.exe"), "{spec:?}");
    let pane = start(spec, dir.path(), Pulse::default());
    // Expanded, so the screen shows it only once cmd has run the line, not as typed.
    pane.type_line(&format!(
        "echo [%{}%][%{}%][%NoDefaultCurrentDirectoryInExePath%][%CD%]",
        names::PANE_ID_VAR,
        names::PANE_VAR
    ));
    pane.wait_for(&format!("[pane-7][1][1][{}]", short(dir.path())));
    pane.type_line("zzprobe");
    pane.type_line(&format!("echo [d%{}%ne]", names::PANE_VAR));
    let screen = pane.wait_for("[d1ne]");
    assert!(!screen.contains("PROBE-RAN-zzprobe"), "cmd ran a program from the folder:\n{screen}");

    // The counter-check: without the variable (removed: the test may run in a Trunkr pane,
    // which has it too), the very same line does run the probe.
    let open = start_with(shell(ShellKind::Cmd), dir.path(), Pulse::default(), |env| {
        for (key, value) in env.iter_mut() {
            if key == "NoDefaultCurrentDirectoryInExePath" {
                *value = None;
            }
        }
    });
    open.type_line("zzprobe");
    open.wait_for("PROBE-RAN-zzprobe");
}

#[test]
fn powershell_starts_in_the_folder_with_the_pane_variables() {
    let dir = folder_with_probe();
    let spec = shell(ShellKind::Powershell);
    assert!(spec.file.ends_with("System32\\WindowsPowerShell\\v1.0\\powershell.exe"), "{spec:?}");
    let pulse = Pulse { enabled: true };
    let pane = start(spec, dir.path(), pulse);
    pane.type_line(&format!(
        "echo \"[$env:{}][$env:TERM][$env:{}][f$env:{}][$env:{}][$((Get-Location).Path)]\"",
        names::PANE_ID_VAR,
        names::USAGE_VAR,
        names::FILE_MENTIONS_VAR,
        names::QUEUE_DIR_VAR
    ));
    pane.wait_for(&format!(
        "[pane-7][xterm-256color][1][f][Q:\\queue\\pane-7][{}]",
        short(dir.path())
    ));
}

/// The app may itself run in a Trunkr pane (the user's terminal is Trunkr): that pane's
/// variables must not reach a pane here.
#[test]
fn a_pane_never_inherits_another_panes_variables() {
    // SAFETY: Windows guards its environment block itself; the race `set_var` warns of is Unix's.
    unsafe {
        std::env::set_var(names::QUEUE_DIR_VAR, "C:\\other\\queue\\pane-3");
        std::env::set_var(names::FILE_MENTIONS_VAR, "1");
    }
    let dir = tempfile::tempdir().unwrap();
    let pane = start(shell(ShellKind::Powershell), dir.path(), Pulse::default());
    pane.type_line(&format!(
        "echo \"[q$env:{}][m$env:{}][$env:{}]\"",
        names::QUEUE_DIR_VAR,
        names::FILE_MENTIONS_VAR,
        names::PANE_ID_VAR
    ));
    pane.wait_for("[q][m][pane-7]");
}

#[test]
fn pwsh_starts_when_installed() {
    let spec = shell(ShellKind::Pwsh);
    // Not `ends_with`: that compares bytes, and the name comes as PATH has it (`pwsh.EXE`).
    let name = spec.file.file_name().unwrap().to_string_lossy().to_lowercase();
    if name != "pwsh.exe" {
        eprintln!("no pwsh on PATH: {spec:?}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pane = start(spec, dir.path(), Pulse::default());
    let id = names::PANE_ID_VAR;
    pane.type_line(&format!("echo \"[$env:{id}][$($PSVersionTable.PSVersion.Major -ge 7)]\""));
    pane.wait_for("[pane-7][True]");
}

/// Boots the default WSL distribution, so not part of every run:
/// `cargo test -p trunkr_term --test shells -- --ignored`.
#[test]
#[ignore]
fn wsl_starts() {
    let dir = tempfile::tempdir().unwrap();
    let pane = start(shell(ShellKind::Wsl), dir.path(), Pulse::default());
    pane.type_line("echo \"[w$((6*7))]\"");
    pane.wait_for("[w42]");
}

/// The folder the pane's terminal last took from an OSC 7, once it is `want` (#1036).
fn wait_for_report(pane: &Pane, want: &Path) {
    let want = std::fs::canonicalize(want).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let got = pane.terminal.reported_cwd();
        if got.as_ref().and_then(|g| std::fs::canonicalize(g).ok()).as_ref() == Some(&want) {
            return;
        }
        assert!(Instant::now() < deadline, "reported {got:?}, not {want:?}:\n{}", pane.screen());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A folder with `sub` and `other` in it.
fn two_folders() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::create_dir(dir.path().join("other dir")).unwrap();
    dir
}

#[test]
fn cmd_reports_its_folder_after_cd_with_its_own_prompt_kept() {
    let dir = two_folders();
    let pane = start(shell(ShellKind::Cmd), dir.path(), Pulse::default());
    wait_for_report(&pane, dir.path());
    pane.type_line("cd sub");
    wait_for_report(&pane, &dir.path().join("sub"));
    // cmd's default prompt, as without the report.
    pane.wait_for(&format!("{}>", short(&dir.path().join("sub"))));
    pane.type_line("cd \"..\\other dir\"");
    wait_for_report(&pane, &dir.path().join("other dir"));

    // A prompt of the user's own stays theirs.
    let root = std::env::var("SystemRoot").ok();
    let env = ShellEnv {
        windows: true,
        shell_env: None,
        system_root: root.as_deref(),
        prompt: Some("[mine]$G"),
        which: &which,
    };
    let own = start(resolve_shell(ShellKind::Cmd, &env), dir.path(), Pulse::default());
    own.wait_for("[mine]>");
    own.type_line("cd sub");
    wait_for_report(&own, &dir.path().join("sub"));
}

fn powershell_reports_its_folder(kind: ShellKind) {
    let dir = two_folders();
    let pane = start(shell(kind), dir.path(), Pulse::default());
    wait_for_report(&pane, dir.path());
    pane.type_line("cd sub");
    wait_for_report(&pane, &dir.path().join("sub"));
    // PowerShell's own prompt, as without the report.
    pane.wait_for(&format!("PS {}>", short(&dir.path().join("sub"))));
    pane.type_line("Set-Location '..\\other dir'");
    wait_for_report(&pane, &dir.path().join("other dir"));
    // Off the disk the last folder stays.
    pane.type_line("cd Env:");
    pane.wait_for("PS Env:\\>");
    assert_eq!(
        pane.terminal.reported_cwd().map(|d| std::fs::canonicalize(d).unwrap()),
        Some(std::fs::canonicalize(dir.path().join("other dir")).unwrap())
    );
}

#[test]
fn powershell_reports_its_folder_after_cd() {
    powershell_reports_its_folder(ShellKind::Powershell);
}

/// A profile's prompt that shows whether the last command failed still does, behind the report.
#[test]
fn a_profiles_prompt_still_sees_the_last_commands_failure() {
    let dir = two_folders();
    let mut spec = shell(ShellKind::Powershell);
    let profile = "function global:prompt { \"[ok=$?]> \" }\n";
    spec.args[2] = trunkr_core::shell::powershell_encoded(&format!(
        "{profile}{}",
        trunkr_core::shell::POWERSHELL_REPORT
    ));
    let pane = start(spec, dir.path(), Pulse::default());
    pane.wait_for("[ok=True]>");
    wait_for_report(&pane, dir.path());
    pane.type_line("Get-Item no-such-thing-here");
    pane.wait_for("[ok=False]>");
    pane.type_line("cd sub");
    wait_for_report(&pane, &dir.path().join("sub"));
    pane.wait_for("[ok=True]>");
}

/// WHEN a profile sets the strict mode THEN the prompt, its report and the mark of a command that
/// failed are as without it, after a command too.
#[test]
fn a_profiles_strict_mode_leaves_the_prompt_as_it_is() {
    let dir = two_folders();
    let mut spec = shell(ShellKind::Powershell);
    spec.args[2] = trunkr_core::shell::powershell_encoded(&format!(
        "Set-StrictMode -Version Latest\n{}",
        trunkr_core::shell::POWERSHELL_REPORT
    ));
    let pane = start(spec, dir.path(), Pulse::default());
    wait_for_report(&pane, dir.path());
    pane.type_line("cd sub");
    wait_for_report(&pane, &dir.path().join("sub"));
    pane.wait_for(&format!("PS {}>", short(&dir.path().join("sub"))));
    pane.type_line("Get-Item no-such-thing-here; cd '..\\other dir'; Get-Item no-such-thing-here");
    wait_for_report(&pane, &dir.path().join("other dir"));
    let prompts = pane.terminal.text().landmarks(None).prompts;
    let failed: Vec<bool> = prompts.into_iter().map(|(_, failed)| failed).collect();
    assert_eq!(failed, [false, true, false], "{}", pane.screen());
}

/// WHEN a command fails THEN its prompt is known as one whose command did, in PowerShell; a prompt
/// is known in cmd too, which cannot say how a command ended.
#[test]
fn a_prompt_is_known_and_powershells_failed_commands_too() {
    let dir = two_folders();
    let prompts = |pane: &Pane| -> Vec<bool> {
        pane.terminal.text().landmarks(None).prompts.into_iter().map(|(_, failed)| failed).collect()
    };
    let wait = |pane: &Pane, want: &[bool]| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while prompts(pane) != want {
            assert!(
                Instant::now() < deadline,
                "{:?}, not {want:?}:\n{}",
                prompts(pane),
                pane.screen()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let pane = start(shell(ShellKind::Powershell), dir.path(), Pulse::default());
    wait(&pane, &[false]);
    pane.type_line("Get-Item no-such-thing-here");
    wait(&pane, &[true, false]);
    // An empty line runs nothing, and fails nothing again.
    pane.type_line("");
    wait(&pane, &[true, false, false]);
    pane.type_line("cmd /c exit 3");
    wait(&pane, &[true, false, true, false]);
    pane.type_line("cd Env:");
    wait(&pane, &[true, false, true, false, false]);

    let pane = start(shell(ShellKind::Cmd), dir.path(), Pulse::default());
    wait(&pane, &[false]);
    pane.type_line("no-such-program-here");
    wait(&pane, &[false, false]);
}

#[test]
fn pwsh_reports_its_folder_after_cd_when_installed() {
    let name = shell(ShellKind::Pwsh).file.file_name().unwrap().to_string_lossy().to_lowercase();
    if name != "pwsh.exe" {
        eprintln!("no pwsh on PATH");
        return;
    }
    powershell_reports_its_folder(ShellKind::Pwsh);
}

/// The screen without its empty rows at the end, and how many rows are above it.
fn rows_and_history(pane: &Pane) -> (Vec<String>, usize) {
    let screen = pane.screen();
    let mut rows: Vec<_> = screen.lines().map(|row| row.trim_end().to_owned()).collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    (rows, pane.terminal.place().history)
}

/// "Clear" empties the screen in each shell, at its prompt and while a program runs: the text is
/// in the scrollback, and what is typed after it stands where the shell thinks it does. On the
/// bundled pseudoconsole, which can empty its rows and says when `cls` ran.
#[test]
fn a_cleared_screen_goes_on_from_its_first_row() {
    beside::beside("a_cleared_screen_goes_on_from_its_first_row", cleared_screens);
}

fn cleared_screens() {
    use trunkr_core::shell::{Clear, clear_by};
    let dir = tempfile::tempdir().unwrap();
    for (kind, way) in [(ShellKind::Cmd, Clear::Cls), (ShellKind::Powershell, Clear::CtrlL)] {
        let spec = shell(kind);
        let program = spec.file.clone();
        let pane = start(spec, dir.path(), Pulse::default());
        let by = || {
            let at = pane.terminal.cursor_at()?;
            clear_by(true, Some(&program), false, pane.terminal.clears_rows(), at)
        };
        let until = |what: &str, met: &dyn Fn(&[String], usize) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let (rows, above) = rows_and_history(&pane);
                if met(&rows, above) {
                    return;
                }
                assert!(Instant::now() < deadline, "{kind:?}, {what}: {above} above {rows:?}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let ends = |rows: &[String], end: &str| rows.last().is_some_and(|row| row.ends_with(end));
        pane.type_line("echo first");
        until("a prompt", &|rows, _| rows.iter().any(|r| r == "first") && by() == Some(way));
        pane.terminal.input(b"echo ha");
        until("a line", &|rows, _| ends(rows, "echo ha"));
        assert_eq!(by(), Some(way), "{kind:?}");
        pane.terminal.clear_screen(way);
        until("cleared", &|rows, above| rows.len() <= 2 && ends(rows, "echo ha") && above >= 3);
        // The line goes on where it is: its edits land on it.
        pane.terminal.input(b"\x1b[Do");
        until("edited", &|rows, _| ends(rows, "echo hoa"));
        pane.type_line("");
        until("run", &|rows, _| rows.iter().any(|row| row == "hoa") && by() == Some(way));

        // A program that prints lines: right behind one, before the next.
        pane.type_line("ping -n 4 127.0.0.1");
        until("a program", &|rows, _| {
            by() == Some(Clear::Rows) && rows.last().is_some_and(|row| row.contains("127.0.0.1:"))
        });
        let before = pane.terminal.place().history;
        pane.terminal.clear_screen(Clear::Rows);
        // What it prints at that very moment may be there already.
        let (rows, _) = rows_and_history(&pane);
        assert!(rows.len() <= 1, "{kind:?} {rows:?}");
        assert!(pane.terminal.place().history >= before + 5, "{kind:?}");
        until("the program's end", &|_, _| by() == Some(way));
        pane.terminal.input(b"echo hi\x1b[D\x1b[Do");
        until("a second line", &|rows, _| ends(rows, "echo ohi"));
        pane.type_line("");
        until("run again", &|rows, _| rows.iter().any(|row| row == "ohi"));
        let (rows, _) = rows_and_history(&pane);
        assert!(rows.len() <= 14, "{kind:?} {rows:?}");
    }
}

/// WHEN what starts the shell passes Ctrl+C over, as a kept terminal's holder does by the way it is
/// started THEN Ctrl+C still ends what runs in the shell.
#[test]
fn ctrl_c_ends_a_program_whatever_started_the_shell() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: a plain call on this process.
    unsafe { SetConsoleCtrlHandler(None, 1) };
    let dir = tempfile::tempdir().unwrap();
    let pane = start(shell(ShellKind::Cmd), dir.path(), Pulse::default());
    pane.type_line("ping -n 90 127.0.0.1");
    pane.wait_for("127.0.0.1:");
    pane.terminal.input(b"\x03");
    pane.type_line("echo it^s over");
    pane.wait_for("its over");
}
