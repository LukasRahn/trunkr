//! A wider pane keeps a program's rows apart (#1152). Windows' own pseudoconsole drops the cursor
//! move after a row a program filled exactly, so the terminal took such a row for a wrapped one
//! and joined it with the next once the pane got wider. Each test runs as a copy of this binary
//! with the bundled one beside it, so it picks its pseudoconsole as the app and the holder do
//! (`conpty`). The files are those `node scripts/conpty.mjs` fetches: from `TRUNKR_CONPTY_DIR`
//! (CI), else from the build folder's `debug` (`node scripts/conpty.mjs target/debug`).
#![cfg(windows)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use trunkr_core::palette::ThemeId;
use trunkr_term::{SpawnSpec, Terminal, WindowSize};

/// The pane's size before and after it gets wider.
const COLS: u16 = 40;
const ROWS: u16 = 12;
const WIDE: u16 = 100;

/// The variable that names the printer's steps.
const STEPS: &str = "TRUNKR_REFLOW_STEPS";

/// Set in a copy of this binary that [`beside`] started.
const COPY: &str = "TRUNKR_REFLOW_COPY";

/// Not a test: the program the tests here run in their pane (this same binary, asked for this
/// one alone). It prints the steps `STEPS` names, each a moment after the last as a program's
/// frames come, then waits to be ended.
#[test]
fn printer() {
    let Ok(name) = std::env::var(STEPS) else { return };
    vt_output();
    let mut out = std::io::stdout();
    for step in steps(&name) {
        out.write_all(step.as_bytes()).unwrap();
        out.flush().unwrap();
        std::thread::sleep(Duration::from_millis(300));
    }
    if name == "width" {
        write!(out, "\r\ncolumn {}\r\nprinted", cursor_column()).unwrap();
        out.flush().unwrap();
    }
    std::thread::sleep(Duration::from_secs(120));
}

/// What the printer prints for `name`, step by step, on a pane of [`COLS`] columns: rows that it
/// then pushes into the scrollback, where only the terminal's own reflow reaches them.
fn steps(name: &str) -> Vec<String> {
    let full = |c: &str| c.repeat(usize::from(COLS));
    let mut steps = vec!["\x1b[2J\x1b[H".to_owned()];
    match name {
        // A full row, then the cursor to the next row's start: by its place, and by CR and down.
        "moves" => steps.extend([
            format!("{}\x1b[2;1Hafter-cup", full("A")),
            format!("\x1b[4;1H{}\r\x1b[1Bafter-cud", full("B")),
        ]),
        // A full rule with a row under it, then the rule overwritten with a shorter text.
        "rule" => steps.extend([
            format!("\x1b[7;1H{}\x1b[8;1Hbelow-rule", full("─")),
            "\x1b[7;1Hshort".to_owned(),
        ]),
        // A sign with U+FE0F: the printer then says which column the console put the cursor in.
        "width" => {
            steps.push("\u{26a0}\u{fe0f}".to_owned());
            return steps;
        }
        _ => panic!("no steps {name:?}"),
    }
    steps.push(format!("\x1b[{ROWS};1H{}printed", "\r\n".repeat(usize::from(ROWS))));
    steps
}

/// The printer's console takes VT sequences.
fn vt_output() {
    use windows_sys::Win32::System::Console::{
        ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle,
        STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    // SAFETY: plain calls on this process's own console output.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(out, &mut mode);
        SetConsoleMode(out, mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
    }
}

/// The column the printer's console has its cursor in.
fn cursor_column() -> i16 {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: a plain query on this process's own console output, into a zeroed local.
    unsafe {
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        assert!(GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut info) != 0);
        info.dwCursorPosition.X
    }
}

/// The folder with the pinned pseudoconsole.
fn bundled_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TRUNKR_CONPTY_DIR") {
        return dir.into();
    }
    let exe = std::env::current_exe().unwrap();
    exe.parent().and_then(Path::parent).expect("the build folder").to_path_buf()
}

/// Runs `body`, the test `name`, in a copy of this binary with the pinned files beside it.
fn beside(name: &str, body: fn()) {
    if std::env::var_os(COPY).is_some() {
        return body();
    }
    let from = bundled_dir();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("reflow.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    for (file, _) in trunkr_term::conpty::FILES {
        if let Err(e) = std::fs::copy(from.join(file), dir.path().join(file)) {
            panic!("{file}: {e}: node scripts/conpty.mjs {}", from.display());
        }
    }
    let args = [name, "--exact", "--nocapture", "--test-threads=1"];
    let status = std::process::Command::new(&exe).args(args).env(COPY, "1").status().unwrap();
    // The console host may outlive the copy for a moment and hold its file.
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::remove_dir_all(dir.path()).is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(status.success(), "{name} failed in the copy: {status}");
}

/// Where the `conpty.dll` this process loaded is, if it loaded one.
fn loaded_conpty() -> Option<PathBuf> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    let name: Vec<u16> = "conpty.dll".encode_utf16().chain(Some(0)).collect();
    let mut path = [0u16; 1024];
    // SAFETY: a module of this process, and a buffer as long as said.
    let len = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return None;
        }
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32)
    };
    Some(PathBuf::from(String::from_utf16_lossy(&path[..len as usize])))
}

fn has(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line == text)
}

struct Pane {
    terminal: Terminal,
    _woken: async_channel::Receiver<()>,
}

impl Pane {
    /// The printer printing `steps`, once it printed all.
    fn run(steps: &str) -> Pane {
        let exe = std::env::current_exe().unwrap();
        let args = ["printer", "--exact", "--nocapture", "--test-threads=1"].map(String::from);
        let pane = Pane::start(exe, Vec::from(args), vec![(STEPS.into(), Some(steps.into()))]);
        pane.wait_until(|_, rows| has(rows, "printed"));
        pane
    }

    /// `program` in a pane of [`COLS`] × [`ROWS`] on the bundled pseudoconsole.
    fn start(program: PathBuf, args: Vec<String>, env: Vec<(String, Option<String>)>) -> Pane {
        let spec = SpawnSpec { program, args, cwd: std::env::temp_dir(), env };
        let size = WindowSize { num_cols: COLS, num_lines: ROWS, cell_width: 8, cell_height: 17 };
        let (wake, woken) = async_channel::bounded(1);
        let theme = *ThemeId::Graphite.terminal();
        let terminal = Terminal::spawn(size, &spec, theme, wake, None).expect("spawn");
        let loaded = loaded_conpty().and_then(|dll| std::fs::canonicalize(dll).ok());
        let beside = std::env::current_exe().unwrap().with_file_name("conpty.dll");
        let beside = std::fs::canonicalize(beside).expect("conpty.dll beside the copy");
        assert_eq!(loaded, Some(beside), "not the bundled pseudoconsole");
        Pane { terminal, _woken: woken }
    }

    /// The output's lines (a wrapped one whole, the scrollback's too) and the screen's rows, all
    /// without their trailing blanks.
    fn text(&self) -> (Vec<String>, Vec<String>) {
        let tail = self.terminal.tail_text(200);
        let lines = tail.lines().map(|line| line.trim_end().to_owned()).collect();
        let rows =
            self.terminal.screen_rows().iter().map(|row| row.trim_end().to_owned()).collect();
        (lines, rows)
    }

    /// Waits until `done` says yes to the lines and the rows, 30 seconds at most.
    fn wait_until(&self, done: impl Fn(&[String], &[String]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (lines, rows) = self.text();
            if done(&lines, &rows) {
                return;
            }
            assert!(Instant::now() < deadline, "not there in time:\n{}", lines.join("\n"));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Made [`WIDE`] columns wide; the text once it stayed the same for a second (10 at most).
    fn widened(&self) -> (Vec<String>, Vec<String>) {
        self.terminal.resize(WindowSize { num_cols: WIDE, ..self.terminal.size() });
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut last, mut since) = (self.text(), Instant::now());
        while since.elapsed() < Duration::from_secs(1) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            let now = self.text();
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
        last
    }
}

/// Acceptance: a program fills a row exactly and moves the cursor to the next row, then the pane
/// gets wider: both stay rows of their own.
#[test]
fn a_full_row_and_a_move_to_the_next_stay_two_rows_when_the_pane_gets_wider() {
    let name = "a_full_row_and_a_move_to_the_next_stay_two_rows_when_the_pane_gets_wider";
    beside(name, full_row_and_move);
}

fn full_row_and_move() {
    let pane = Pane::run("moves");
    let (lines, _) = pane.widened();
    for (full, next) in [("A", "after-cup"), ("B", "after-cud")] {
        let full = full.repeat(usize::from(COLS));
        let apart = has(&lines, &full) && has(&lines, next);
        assert!(apart, "{full} and {next} are not two rows:\n{}", lines.join("\n"));
    }
}

/// Acceptance: a full row is overwritten with a shorter text, then the pane gets wider: the next
/// row does not join it.
#[test]
fn a_full_row_overwritten_shorter_does_not_join_the_next_when_the_pane_gets_wider() {
    let name = "a_full_row_overwritten_shorter_does_not_join_the_next_when_the_pane_gets_wider";
    beside(name, full_row_overwritten);
}

fn full_row_overwritten() {
    let pane = Pane::run("rule");
    let (lines, _) = pane.widened();
    let rule = format!("short{}", "─".repeat(usize::from(COLS) - 5));
    let apart = has(&lines, &rule) && has(&lines, "below-rule");
    assert!(apart, "the rule and the row under it are not two rows:\n{}", lines.join("\n"));
}

/// Acceptance: a shell prints one line longer than the pane, then the pane gets wider: that line
/// is one row again, as on Windows' own pseudoconsole.
#[test]
fn a_line_longer_than_the_pane_is_one_row_again_when_the_pane_gets_wider() {
    let name = "a_line_longer_than_the_pane_is_one_row_again_when_the_pane_gets_wider";
    beside(name, long_line);
}

fn long_line() {
    let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let pane = Pane::start(cmd, vec!["/d".into()], vec![("PROMPT".into(), Some("$G".into()))]);
    let long = "0123456789".repeat(6);
    pane.terminal.input(format!("echo {long}\r").as_bytes());
    pane.wait_until(|lines, _| has(lines, &long));
    let (_, rows) = pane.widened();
    assert!(has(&rows, &long), "the line is not one row:\n{}", rows.join("\n"));
}

/// The console counts a sign with U+FE0F as one column, as the terminal does: else a shell that
/// asks for its cursor types beside it.
#[test]
fn a_sign_with_a_variation_selector_is_as_wide_for_the_console_as_for_the_terminal() {
    let name = "a_sign_with_a_variation_selector_is_as_wide_for_the_console_as_for_the_terminal";
    beside(name, sign_width);
}

fn sign_width() {
    let (_, rows) = Pane::run("width").text();
    assert!(has(&rows, "column 1"), "the console counts otherwise:\n{}", rows.join("\n"));
}

/// cmd at its prompt under forty lines of output, in a pane made lower and higher, narrower and
/// wider again: what is typed after each step shows at the prompt, and no line of the output is
/// written over or lost.
#[test]
fn typed_text_stays_at_cmds_prompt_while_the_pane_is_dragged() {
    let name = "typed_text_stays_at_cmds_prompt_while_the_pane_is_dragged";
    beside(name, dragged_prompt);
}

fn dragged_prompt() {
    let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let pane = Pane::start(cmd, vec!["/d".into()], vec![("PROMPT".into(), Some("$G".into()))]);
    pane.wait_until(|_, rows| has(rows, ">"));
    pane.terminal.input(b"for /l %i in (1,1,40) do @echo line %i\r");
    let at_prompt = |lines: &[String]| lines.last().is_some_and(|l| l == ">");
    pane.wait_until(|lines, _| has(lines, "line 40") && at_prompt(lines));
    let start = pane.text().0;
    let steps = [(40, 5), (40, 12), (24, 12), (60, 12), (24, 4), (60, 14), (33, 7), (40, 12)];
    let mut typed = String::from(">");
    for ((num_cols, num_lines), c) in steps.into_iter().zip("abcdefgh".chars()) {
        pane.terminal.resize(WindowSize { num_cols, num_lines, ..pane.terminal.size() });
        // The console hears of the size and of the keys on two pipes.
        std::thread::sleep(Duration::from_millis(500));
        pane.terminal.input(&[c as u8]);
        typed.push(c);
        pane.wait_until(|lines, rows| has(lines, &typed) && has(rows, &typed));
        let lines = pane.text().0;
        let (last, output) = lines.split_last().unwrap();
        assert_eq!((last, output), (&typed, &start[..start.len() - 1]), "{num_cols}x{num_lines}");
    }
}
