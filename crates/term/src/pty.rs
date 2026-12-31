//! One shell in a pty, parsed by alacritty's terminal core on a reader thread of our own
//! (not alacritty's `EventLoop`, so the raw output stays ours to look at: the Pulse lines).

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::{Event, EventListener, VoidListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Flags, LineLength};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{
    self, CursorStyle, Handler, NamedColor, NamedPrivateMode, Processor, Rgb as AnsiRgb,
};
use anyhow::Result;
use portable_pty::{
    Child, ChildKiller, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system,
};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::palette::Theme;
use trunkr_core::servers;
use trunkr_core::shell::{Clear, CursorAt, find_in_path};
use trunkr_core::terminal_look::{CursorLook, CursorShape};
use trunkr_pulse::asking;
use trunkr_pulse::program::{self, Report, program_status};
use trunkr_pulse::scan::{CAN, Cut, Osc, OscScanner};
use trunkr_pulse::state::{AgentState, shown_state};
use trunkr_pulse::title::spinner_title;
use trunkr_pulse::{Key, PulseInfo, Status, parse_pulse_osc, status_after_key};

use crate::answer::{Fed, OnceAnswer, Watch};
use crate::foreground::{in_front, own_keys};
use crate::frame::{Frame, frame, frame_with};
use crate::guard::{Ending, Guard, Utf8Chunks};
use crate::marks::{MAX_PUSHES, MarkCap};
use crate::mouse::{Action, MouseEvent, Tracking, encode, wanted};
use crate::network::on_network;
use crate::notes::{Notes, prompt_in};
use crate::osc::{hostname, resolve_osc7};
use crate::search;
use trunkr_core::osc::decode_osc52_payload;
use trunkr_core::paste::needs_multiline_paste_warning;
use trunkr_core::ssh_guard::SshGuards;

/// Bytes for the shell, written by a thread of their own: a write blocks while the pty's input
/// pipe is full (a big paste into a busy program), and neither the UI thread nor the parser —
/// which holds the terminal's lock while it answers a query — may wait for that.
pub(crate) type PtyWriter = mpsc::Sender<Vec<u8>>;

/// The terminal's own replies to a program's queries (cursor position, colours, size) that wait
/// for the pty, at most: a program that prints queries but never reads its input would grow the
/// queue without end. More are dropped, as xterm drops a reply it cannot deliver.
const MAX_QUEUED_REPLIES: usize = 1024;

/// How long an exit waits for the reader to take the program's last output.
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// Lines kept above the screen by default.
const SCROLLBACK: usize = 10_000;

/// Pulse lines kept until the UI takes them, the newest: the UI takes them after every batch of
/// output, so only a flood of forged ones ever reaches this.
const MAX_PULSE_LINES: usize = 256;

/// Where a pane's holder sends the program's output as it comes (#765): called with each chunk
/// read, under the terminal's lock, so it must not take that lock. `false` takes it off.
pub type Tap = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// What the parser reports back while it holds the terminal's lock — so it must not take it.
struct Shared {
    writer: PtyWriter,
    /// The terminal's replies, bounded ([`MAX_QUEUED_REPLIES`]). `writer` carries the user's
    /// bytes, which are never dropped.
    replies: mpsc::SyncSender<Vec<u8>>,
    title: Mutex<Option<String>>,
    /// When the title last began to show that Codex works, in ms since the epoch.
    spins: Mutex<Option<u64>>,
    size: Mutex<WindowSize>,
    /// The terminal's colours (#815: a theme file's too): the parser thread holds the lock only to
    /// copy them, so it never waits for the UI.
    theme: Mutex<Theme>,
    /// The text a program last wrote to the clipboard (OSC 52), for the UI thread to put there.
    /// Only the last one: the UI would overwrite the earlier ones of a batch at once anyway.
    clipboard: Mutex<Option<String>>,
    /// The folder the shell last reported (OSC 7), checked to be a local path; not yet whether
    /// it is a directory: the reader never waits for the disk.
    cwd: Mutex<Option<PathBuf>>,
    cwd_changed: AtomicBool,
    /// The output named a server of this computer since the last look.
    names_server: AtomicBool,
    /// When it did, the same folder too: Windows' shells do at each prompt.
    prompt_at: Mutex<Option<SystemTime>>,
    /// The payloads of the Pulse lines (OSC 777) not yet taken, oldest first, still unparsed.
    pulse: Mutex<Vec<String>>,
    /// A program's last status report (OSC 7501, #759) not yet taken: each replaces the one before.
    program: Mutex<Option<PulseInfo>>,
    /// The status a pane on this terminal shows now, for an attach to replay.
    replay: Mutex<Replay>,
    /// The program's exit code once it has ended.
    exit_code: Mutex<Option<u32>>,
    /// A question in the output the UI armed an answer for ([`Terminal::answer_once`]).
    answer: Mutex<Option<OnceAnswer>>,
    /// Where the output goes besides the parser ([`Terminal::attach`]).
    tap: Mutex<Option<Tap>>,
    /// How many lines of history the terminal keeps.
    scrollback: AtomicUsize,
    /// The process group that turned the Kitty keyboard protocol on (`foreground::own_keys`), 0 for
    /// none that may have it. Written under the terminal's lock.
    keys_of: AtomicU32,
    /// Answers no query: a terminal on a pane's holder, whose own terminal answers them (#765).
    quiet: bool,
    /// How often its text changed (output, a resize, the scrollback's length), counted under the
    /// terminal's lock: a search that found nothing holds while it stays ([`search::Missed`]).
    changes: AtomicU64,
    /// What the output says beside its text: its links' addresses, its prompts.
    notes: Mutex<Notes>,
    /// When the screen was cleared by a command that takes the scrollback with it ([`Clear::Cls`]):
    /// what it says about that is left out once.
    keeps: Mutex<Option<Instant>>,
    /// The cursor of a program that asks for none ([`Terminal::set_cursor`]).
    cursor: Mutex<CursorLook>,
}

impl Shared {
    /// The options of its terminal, as the settings are now.
    fn config(&self) -> Config {
        let default_cursor_style = cursor_style(*self.cursor.lock().unwrap());
        let lines = self.scrollback.load(Ordering::Relaxed);
        Config { default_cursor_style, ..term_config(lines) }
    }

    fn new(
        writer: PtyWriter,
        replies: mpsc::SyncSender<Vec<u8>>,
        size: WindowSize,
        theme: Theme,
        quiet: bool,
        before: Before,
    ) -> Shared {
        Shared {
            writer,
            replies,
            title: Mutex::new(None),
            spins: Mutex::new(None),
            size: Mutex::new(size),
            theme: Mutex::new(theme),
            clipboard: Mutex::new(None),
            cwd_changed: AtomicBool::new(before.cwd.is_some()),
            names_server: AtomicBool::new(false),
            cwd: Mutex::new(before.cwd),
            prompt_at: Mutex::new(None),
            pulse: Mutex::new(Vec::new()),
            program: Mutex::new(None),
            replay: Mutex::new(Replay { before: before.since, ..Replay::default() }),
            exit_code: Mutex::new(None),
            answer: Mutex::new(None),
            tap: Mutex::new(None),
            quiet,
            scrollback: AtomicUsize::new(before.scrollback.unwrap_or(SCROLLBACK)),
            keys_of: AtomicU32::new(0),
            changes: AtomicU64::new(0),
            notes: Mutex::default(),
            keeps: Mutex::default(),
            cursor: Mutex::default(),
        }
    }

    /// Whether `chunk` names a server of this computer or a port that is taken. Of a flood only the
    /// end is read: a server says little when it starts.
    fn look_servers(&self, chunk: &[u8]) {
        let end = &chunk[chunk.len().saturating_sub(4096)..];
        if servers::names_server(end) || servers::names_taken(end) {
            self.names_server.store(true, Ordering::Relaxed);
        }
    }

    /// The terminal's text changed: called under the terminal's lock, after the change.
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
    }

    /// An OSC 52, 7 or 7501 from the shell's output: a clipboard write is kept for the UI thread, a
    /// folder report taken if it can be a local one, a program's status kept for the UI and its
    /// question whether we speak that answered.
    fn take_osc(&self, osc: &Osc, hostname: &str) {
        match osc.number {
            7501 => match program::parse(&osc.payload) {
                Some(Report::Query) => self.reply(program::QUERY_REPLY.to_vec()),
                Some(Report::Status(info)) => *self.program.lock().unwrap() = Some(*info),
                None => {}
            },
            52 => {
                if let Some(text) = decode_osc52_payload(&osc.payload) {
                    *self.clipboard.lock().unwrap() = Some(text);
                }
            }
            7 => {
                let Some(dir) = resolve_osc7(&osc.payload, hostname) else { return };
                *self.prompt_at.lock().unwrap() = Some(SystemTime::now());
                let mut cwd = self.cwd.lock().unwrap();
                if cwd.as_ref() != Some(&dir) {
                    *cwd = Some(dir);
                    self.cwd_changed.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }

    /// The terminal's answer to a program's query, unless it is [`Shared::quiet`]: two answers
    /// would reach the program. A holder's own terminal answers, attached or not, so a program
    /// that asks never waits for an app.
    fn reply(&self, reply: Vec<u8>) {
        if !self.quiet {
            let _ = self.replies.try_send(reply);
        }
    }

    /// Keeps `lines` for the UI, at most [`MAX_PULSE_LINES`] of them, the newest.
    fn keep_pulse(&self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        let mut kept = self.pulse.lock().unwrap();
        kept.extend(lines);
        let over = kept.len().saturating_sub(MAX_PULSE_LINES);
        kept.drain(..over);
    }

    /// Output for the armed answer, if one is: its reply goes to the program once.
    fn watch_answer(&self, text: &str) {
        let mut armed = self.answer.lock().unwrap();
        let Some(answer) = armed.as_mut() else { return };
        match answer.feed(text, Instant::now()) {
            Fed::Waiting => {}
            Fed::Expired => *armed = None,
            Fed::Answer(reply) => {
                *armed = None;
                let _ = self.writer.send(reply);
            }
        }
    }

    fn theme(&self) -> Theme {
        *self.theme.lock().unwrap()
    }

    /// The Kitty keyboard protocol's flags the keys follow in the terminal that `term` shows, on
    /// which shell `pid` runs: 0 once whoever turned them on is not in front any more.
    fn keys(&self, term: &Term<Listener>, pid: Option<u32>) -> u8 {
        let flags = keyboard_flags(*term.mode());
        let of = Some(self.keys_of.load(Ordering::Relaxed)).filter(|&of| flags != 0 && of != 0);
        if of.is_some() && of == pid.and_then(in_front) { flags } else { 0 }
    }
}

/// A status as it came (the OSC's payload) and as a pane reads it.
type Told = (String, PulseInfo);

/// The status a pane on this terminal shows now, as the output and the keys left it (#857): the
/// last Pulse line, and the last program report (OSC 7501) if one came after it, which a pane
/// weighs against the line. A holder's terminal sends them after its first paint
/// ([`Terminal::attach`]): an app that attaches shows what its pane showed, and what came while
/// no app was there.
// shortcut: a pane stamps a replayed status with the attach's time, so a start report older than
// it is refused (a program's resting report, then a new Claude at its prompt, shows the report)
// and a plan readout on the line shows as fresh; carry the line's time in the holder's `State` if
// either is seen. That would also let an `idle` line be replayed as it came.
#[derive(Default)]
struct Replay {
    line: Option<Told>,
    report: Option<Told>,
    /// Counts the lines and the reports: a look whether what said the last one still runs ends only
    /// the one it began with.
    reports: u64,
    /// When the state a pane shows began (#1185), in ms since the epoch: another word for the same
    /// state (another tool) keeps it.
    since: u64,
    /// When the first state to come began, as the holder this terminal attached to has it.
    before: Option<u64>,
    /// When the agent was last put to work, in ms since the epoch. A question in the middle of that
    /// starts nothing new.
    worked: Option<u64>,
}

/// What a chunk's OSCs say of the status ([`Replay::read`]).
struct Said {
    line: Option<Told>,
    report: Option<Told>,
    /// Some of them said that it works, maybe not the last.
    works: bool,
}

impl Replay {
    /// Of a chunk's OSCs, the last Pulse line and the last program report after it that a pane
    /// would take. Read before the terminal is locked.
    fn read(oscs: &[Osc]) -> Said {
        let last = |number: u16| {
            let mut of = oscs.iter().enumerate().rev().filter(|(_, osc)| osc.number == number);
            of.find_map(|(at, osc)| {
                let info = told(osc)?;
                Some((at, (osc.payload.clone(), info)))
            })
        };
        let (line, report) = (last(777), last(7501));
        let line_at = line.as_ref().map(|(at, _)| *at);
        let report = report.filter(|(at, _)| line_at.is_none_or(|line| *at > line));
        let works = oscs.iter().filter_map(told).any(|info| info.status == Status::Working);
        Said { line: line.map(|(_, said)| said), report: report.map(|(_, said)| said), works }
    }

    /// What [`Replay::read`] found in the next chunk. A line ends what a report before it said:
    /// a pane never shows that report again. A session's end (`idle`) is kept as a program's
    /// `clear`: a pane hears that its conversation is over, and the start report decides what comes
    /// then (Ready for a new session at its prompt, which says nothing until its first prompt;
    /// nothing once it ended too), where a replayed line would be newer than that report and win.
    fn note(&mut self, Said { line, report, works }: Said) {
        let was = self.state();
        if let Some(line) = line {
            let over = line.1.key == Some(Key::Idle);
            self.report = over.then(|| ("state=clear".to_owned(), program::cleared()));
            self.line = (!over).then_some(line);
            self.reports += 1;
        }
        if report.is_some() {
            self.report = report;
            self.reports += 1;
        }
        self.moved(was);
        // Put to work and through with it in one chunk.
        if works && !at_work(was) && !at_work(self.state()) {
            self.worked = Some(epoch_now_ms());
        }
    }

    /// The state a pane shows until the user looked at it.
    fn state(&self) -> Option<AgentState> {
        shown_state(self.shown().as_ref(), false)
    }

    /// Times the state a pane shows now, if it is another than `was`.
    fn moved(&mut self, was: Option<AgentState>) {
        let now = self.state();
        // What the holder timed is the first status's alone, even one that shows no state (an
        // older holder times an idle agent too).
        let before = if self.shown().is_some() { self.before.take() } else { None };
        if now.is_some() && now != was {
            self.since = before.unwrap_or_else(epoch_now_ms);
        }
        if now == Some(AgentState::Working) && !at_work(was) {
            self.worked = Some(self.since);
        }
    }

    /// What a pane shows: the line, then the report weighed against it (`take_pulse`). Claude Code's
    /// says when the question in its line is over.
    fn shown(&self) -> Option<PulseInfo> {
        let line = self.line.as_ref().map(|(_, info)| info.clone());
        match &self.report {
            Some((_, report)) => asking::after(line.as_ref(), report)
                .or_else(|| program_status(report.clone(), line.as_ref()))
                .or(line),
            None => line,
        }
    }

    /// A bare Esc or Ctrl+C (`key`) puts an agent at work or asking back at its prompt, which no
    /// hook reports (`status_after_key`, #1355): a pane says so itself, so the replay says nothing.
    // shortcut: a pane attached after such a key shows the start report's Ready, without the
    // mode and usage the pane had; replay `status_after_key`'s status as a line if that is missed.
    fn interrupt(&mut self, key: &[u8]) {
        // Of a question Claude Code says itself whether it was the end.
        if self.report.as_ref().is_some_and(|(_, said)| said.status == Status::Waiting) {
            return;
        }
        if status_after_key(key, self.shown().as_ref()).is_some() {
            (self.line, self.report) = (None, None);
        }
    }

    /// The bytes after a paint: the line, then the report.
    fn write(&self, out: &mut Vec<u8>) {
        for (number, said) in [(777, &self.line), (7501, &self.report)] {
            if let Some((payload, _)) = said {
                out.extend_from_slice(format!("\x1b]{number};{payload}\x1b\\").as_bytes());
            }
        }
    }
}

/// Whether an agent in `state` is in the middle of a turn.
fn at_work(state: Option<AgentState>) -> bool {
    matches!(state, Some(AgentState::Working | AgentState::NeedsYou))
}

/// The status a pane takes from `osc`: a Pulse line's or a program report's. Its payload
/// written back frames the same on the other side: the scanner kept no C0 control in it, and no
/// parser ends an OSC at anything else it holds. (Invalid UTF-8 came back as U+FFFD, which can
/// grow a line of nearly 64 KiB past the scanner's cap, so the other side skips it: no hook's
/// line is either.)
fn told(osc: &Osc) -> Option<PulseInfo> {
    match osc.number {
        777 => parse_pulse_osc(&osc.payload),
        7501 => match program::parse(&osc.payload)? {
            Report::Status(info) => Some(*info),
            Report::Query => None,
        },
        _ => None,
    }
}

pub struct Listener(Arc<Shared>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let shared = &self.0;
        let reply = match event {
            // The terminal's own answers (cursor position and the like). ConPTY asks for the
            // cursor position at startup and waits for the answer.
            Event::PtyWrite(text) => text,
            // A program asking for a colour (OSC 10/11/12, OSC 4), e.g. to tell dark from light.
            // shortcut: answers from the theme, not from colours a program set itself.
            Event::ColorRequest(index, format) => format(theme_rgb(&shared.theme(), index)),
            Event::TextAreaSizeRequest(format) => format(*shared.size.lock().unwrap()),
            Event::Title(title) => {
                let mut now = shared.title.lock().unwrap();
                if spinner_title(&title) && !now.as_deref().is_some_and(spinner_title) {
                    *shared.spins.lock().unwrap() = Some(epoch_now_ms());
                }
                *now = Some(title);
                return;
            }
            Event::ResetTitle => {
                *shared.title.lock().unwrap() = None;
                return;
            }
            _ => return,
        };
        shared.reply(reply.into_bytes());
    }
}

/// The terminal's settings: `scrollback` lines of history; OSC 52 left to our own handling
/// (`crate::osc`); a cursor that blinks unless a program asks for a steady one (DECSCUSR, DECRST
/// 12) — whether it blinks at all is the pane's call (only the active one). A double-click's word
/// ends where xterm.js's `wordSeparator` says (plus a tab), so a path, a URL or `file:line:col` is
/// one word; alacritty's own set also ends one at `:`, `|`, `<`, `>`.
fn term_config(scrollback: usize) -> Config {
    Config {
        scrolling_history: scrollback,
        osc52: Osc52::Disabled,
        default_cursor_style: crate::paint::DEFAULT_CURSOR,
        semantic_escape_chars: " ()[]{}',\"`\t".into(),
        kitty_keyboard: KITTY_KEYBOARD,
        ..Config::default()
    }
}

/// Whether a program may turn on the Kitty keyboard protocol (#1153): the keys then follow its flags
/// (`trunkr_core::input::encode_for`), and a query is answered. Not on Windows: nothing there says
/// which program turned it on, so one ended by force would leave a shell whose Ctrl+C does nothing.
const KITTY_KEYBOARD: bool = cfg!(not(windows));

/// Turns the Kitty keyboard protocol off, on both screens, with all that programs pushed of it:
/// alacritty forgets it when the setting changes, and has no other way that reaches the screen
/// which does not show. `config`: the terminal's settings as they are. What a synchronized update
/// still holds back is yet to be pushed, so it stays counted.
fn plain_keys(parser: &Processor, term: &mut Term<Listener>, marks: &mut MarkCap, config: Config) {
    term.set_options(Config { kitty_keyboard: !config.kitty_keyboard, ..config.clone() });
    term.set_options(config);
    if parser.sync_bytes_count() == 0 {
        marks.no_pushes();
    }
}

/// After a chunk: whether what programs pushed of the protocol is to go ([`plain_keys`]), as no
/// more of it has room or half of the room holds what nobody uses.
fn pushes_go(term: &Term<Listener>, marks: &MarkCap) -> bool {
    let room = MAX_PUSHES - marks.pushes();
    room == 0 || room < MAX_PUSHES / 2 && keyboard_flags(*term.mode()) == 0
}

/// The Kitty keyboard protocol's flags in `mode`, as the protocol numbers them.
fn keyboard_flags(mode: TermMode) -> u8 {
    ((mode & TermMode::KITTY_KEYBOARD_PROTOCOL).bits() >> 18) as u8
}

/// The arrow key a wheel turn by `lines` sends on the alternate screen, `None` elsewhere.
fn wheel_key(mode: TermMode, lines: i32) -> Option<&'static [u8]> {
    if !mode.contains(TermMode::ALT_SCREEN) {
        return None;
    }
    Some(match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1b[A",
        (false, true) => b"\x1bOB",
        (false, false) => b"\x1b[B",
    })
}

/// What a pane getting (`focused`) or losing the keyboard sends: only to a program that asked
/// (DECSET 1004), as xterm.js reports its textarea's focus and blur.
fn focus_report(mode: TermMode, focused: bool) -> Option<&'static [u8]> {
    if !mode.contains(TermMode::FOCUS_IN_OUT) {
        return None;
    }
    Some(if focused { b"\x1b[I" } else { b"\x1b[O" })
}

/// [`Terminal::report_mouse`] on the parts: the bytes for `event` in `mode` on a grid of
/// `size` (columns, lines), or `None` when the mode does not want it, it is off the grid, or it
/// is the same move as the last one (xterm's `triggerMouseEvent`).
fn mouse_bytes(
    mode: TermMode,
    size: (usize, usize),
    event: &MouseEvent,
    last: &mut Option<MouseEvent>,
) -> Option<Vec<u8>> {
    if event.col >= size.0 || event.row >= size.1 || !wanted(Tracking::of(mode), event) {
        return None;
    }
    if event.action == Action::Move && last.as_ref() == Some(event) {
        return None;
    }
    *last = Some(*event);
    encode(event, mode.contains(TermMode::SGR_MOUSE))
}

/// [`Terminal::set_theme`] on the parts, so tests run it without a shell. Colours a program set
/// itself (OSC 4/10/11/12) are dropped, as xterm.js does: a new theme sets every colour anew.
fn retheme(term: &mut Term<Listener>, shared: &Shared, theme: Theme) {
    *shared.theme.lock().unwrap() = theme;
    let named = [NamedColor::Foreground, NamedColor::Background, NamedColor::Cursor];
    for index in (0..256).chain(named.map(|c| c as usize)) {
        term.reset_color(index);
    }
}

/// `chunk` as the parser is to get it, into `bytes` (emptied first): with the scanner's `cuts`, a
/// CAN where an OSC ran past its cap (alacritty's parser keeps every byte of one, so one that
/// never ends would grow it until the app dies), a word of `notes` in place of a link's address
/// (every cell would keep its own) and at a prompt's first character, and without the zero-width
/// characters past `marks`'s cap, which would grow a cell the same way. Done before the terminal
/// is locked.
fn parser_bytes(
    marks: &mut MarkCap,
    notes: &Mutex<Notes>,
    chunk: &[u8],
    cuts: &[Cut],
    bytes: &mut Vec<u8>,
) {
    bytes.clear();
    let mut from = 0;
    for cut in cuts {
        match cut {
            &Cut::Abort(at) => {
                marks.feed(&chunk[from..at], bytes);
                marks.feed(&[CAN], bytes);
                from = at;
            }
            Cut::Link(link) => {
                marks.feed(&chunk[from..link.start], bytes);
                from = link.end;
            }
            Cut::Note(at, note) => {
                marks.feed(&chunk[from..*at], bytes);
                if let Some(one) = notes.lock().unwrap().take(note, bytes) {
                    marks.tag_one(one);
                }
                from = *at;
            }
        }
    }
    marks.feed(&chunk[from..], bytes);
}

/// The style of a cursor that looks like `look`.
pub(crate) fn cursor_style(look: CursorLook) -> CursorStyle {
    let shape = match look.shape {
        CursorShape::Block => ansi::CursorShape::Block,
        CursorShape::Bar => ansi::CursorShape::Beam,
        CursorShape::Underline => ansi::CursorShape::Underline,
    };
    CursorStyle { shape, blinking: look.blinks }
}

/// How long after [`Clear::Cls`] its output is waited for.
const CLS_WAIT: Duration = Duration::from_secs(5);

/// Takes the first "forget the scrollback" out of `bytes` that comes after `since`. The console
/// writes it in one piece, right behind the emptying of the screen.
fn keep_history(since: &Mutex<Option<Instant>>, bytes: &mut Vec<u8>) {
    const FORGET: &[u8] = b"\x1b[3J";
    let mut since = since.lock().unwrap();
    let Some(at) = *since else { return };
    if at.elapsed() > CLS_WAIT {
        *since = None;
    } else if let Some(found) = bytes.windows(FORGET.len()).position(|part| part == FORGET) {
        bytes.drain(found..found + FORGET.len());
        *since = None;
    }
}

/// [`parser_bytes`] into the terminal.
fn advance(parser: &mut Processor, term: &mut Term<Listener>, bytes: &[u8]) {
    // vte never checks a synchronized update's (DEC 2026) deadline itself: one a dead program
    // left open would hold all later output back until 2 MiB.
    if parser.sync_timeout().sync_timeout().is_some_and(|deadline| Instant::now() >= deadline) {
        parser.stop_sync(term);
    }
    parser.advance(term, bytes);
}

fn theme_rgb(theme: &Theme, index: usize) -> AnsiRgb {
    let c = match index {
        0..=255 => theme.indexed(index as u8),
        i if i == NamedColor::Background as usize => theme.background,
        i if i == NamedColor::Cursor as usize => theme.cursor,
        _ => theme.foreground,
    };
    AnsiRgb { r: c.r, g: c.g, b: c.b }
}

/// The program's end of a terminal: a local pty's, or a pane's holder's (#765), which runs the
/// program in a process of its own.
pub struct Remote {
    /// What the program printed (a holder: its first paint, then its output).
    pub reader: Box<dyn Read + Send>,
    /// What goes to the program.
    pub writer: Box<dyn Write + Send>,
    /// The program gets a new size.
    pub resize: Box<dyn Fn(WindowSize) + Send>,
    /// Whoever keeps the text for the next terminal keeps this many lines of history.
    pub scrollback: Box<dyn Fn(usize) + Send>,
    /// The console between the program and this terminal does its part of
    /// [`Terminal::clear_screen`]. `None`: it cannot, and would go on where it was.
    pub clear: Option<Box<dyn Fn(Clear) + Send>>,
    /// The program: its pid, its end, and ending it.
    pub child: Box<dyn Child + Send + Sync>,
    /// What was so before this terminal.
    pub before: Before,
}

/// What a pane's holder knows of its program that neither the first paint nor the output says
/// (#1185).
#[derive(Default)]
pub struct Before {
    /// The folder the shell last reported.
    pub cwd: Option<PathBuf>,
    /// When the state a pane shows began, in ms since the epoch.
    pub since: Option<u64>,
    /// How many lines of history its terminal keeps: the first paint can hold as many.
    pub scrollback: Option<usize>,
}

impl Remote {
    fn local(
        master: Box<dyn MasterPty + Send>,
        child: Box<dyn Child + Send + Sync>,
    ) -> Result<Self> {
        let (reader, writer) = (master.try_clone_reader()?, master.take_writer()?);
        // The pty goes with the terminal: closing ConPTY's ends the console's programs.
        let master = Arc::new(Mutex::new(master));
        let clears = !cfg!(windows) || master.lock().unwrap().clears();
        let console = master.clone();
        let clear = move |how| {
            if how == Clear::Rows {
                console.lock().unwrap().clear();
            }
        };
        let clear = clears.then(|| Box::new(clear) as Box<dyn Fn(Clear) + Send>);
        let resize = Box::new(move |size| {
            let _ = master.lock().unwrap().resize(pty_size(size));
        });
        let scrollback = Box::new(|_| {});
        Ok(Remote { reader, writer, resize, scrollback, clear, child, before: Before::default() })
    }
}

/// Where a view stands in its text ([`Terminal::place`]), in lines.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Place {
    /// How far the view is scrolled up from the bottom.
    pub offset: usize,
    /// The lines above the screen, and the screen's.
    pub history: usize,
    pub rows: usize,
    /// A full-screen program shows, which has no history.
    pub alt: bool,
    /// How many lines came below the view and were not looked at yet.
    pub below: usize,
}

/// Where the view stood when it was last looked at, and the lines that had come below it.
#[derive(Default)]
struct Below {
    offset: usize,
    lines: usize,
}

/// The rows worth finding again, counted from the oldest: they stay where they are while more
/// comes below them. None on a full-screen program's screen.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Landmarks {
    /// The text's count of changes, and how many rows it had.
    pub changes: u64,
    pub rows: usize,
    /// The rows a prompt begins in, and whether its command failed.
    pub prompts: Vec<(usize, bool)>,
    /// The rows a match of the search begins in.
    pub hits: Vec<usize>,
}

/// A terminal's text, for a thread of its own ([`Terminal::text`]).
pub struct Text {
    term: Arc<FairMutex<Term<Listener>>>,
    shared: Arc<Shared>,
}

/// The rows read under one lock of the terminal, so its output and its paint never wait long.
const ROWS_AT_ONCE: usize = 1000;

impl Text {
    /// The whole text's landmarks, with the matches of `search`. Output that comes meanwhile moves
    /// a row by a few at most, and shows in [`Landmarks::changes`].
    pub fn landmarks(&self, search: Option<&str>) -> Landmarks {
        let changes = self.shared.changes.load(Ordering::Relaxed);
        let mut found = Landmarks { changes, ..Landmarks::default() };
        let mut from = 0;
        loop {
            let term = self.term.lock();
            if term.mode().contains(TermMode::ALT_SCREEN) {
                return Landmarks { changes, ..Landmarks::default() };
            }
            let (top, rows) = (term.topmost_line(), term.total_lines());
            found.rows = rows;
            let to = (from + ROWS_AT_ONCE).min(rows);
            let line = |row: usize| top + row;
            {
                let notes = self.shared.notes.lock().unwrap();
                let prompt = |row| Some((row, prompt_in(&term, &notes, line(row))?));
                found.prompts.extend((from..to).filter_map(prompt));
            }
            if let Some(text) = search.filter(|_| from < to) {
                let hits = search::rows(&term, text, line(from), line(to - 1));
                found.hits.extend(hits.into_iter().map(|hit| (hit.0 - top.0) as usize));
            }
            from = to;
            if from >= rows {
                break;
            }
        }
        found.hits.sort_unstable();
        found.hits.dedup();
        found
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    shared: Arc<Shared>,
    sizer: Box<dyn Fn(WindowSize) + Send>,
    /// [`Remote::clear`].
    clearer: Option<Box<dyn Fn(Clear) + Send>>,
    keeper: Box<dyn Fn(usize) + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// The program's process id; `None` when it never started.
    pid: Option<u32>,
    /// The last mouse event reported to the program: the same move twice is sent once.
    last_mouse: Mutex<Option<MouseEvent>>,
    /// What Ctrl+F looks for, marked wherever it shows.
    search_text: Mutex<Option<String>>,
    /// The last text Ctrl+F found nothing for, while nothing came since (#863).
    missed: Mutex<Option<search::Missed>>,
    /// Where the matches of the last text it did find are.
    counted: Mutex<Option<search::Counted>>,
    /// What came below a view that is scrolled up.
    below: Mutex<Below>,
    /// An ssh pane's guards (stored password, init lines) while they are armed.
    guard: Ending,
    /// A [`Terminal::pending`]'s: what the user typed, kept for its program.
    typed: Option<Mutex<mpsc::Receiver<Vec<u8>>>>,
    /// What the user sent, for tests ([`Terminal::take_sent`]).
    #[cfg(feature = "test-support")]
    sent: Mutex<Vec<u8>>,
    /// A test's [`Terminal::keyboard_flags`].
    #[cfg(feature = "test-support")]
    flags: Mutex<Option<u8>>,
}

/// Ctrl+C ends what runs in a shell started from now on. A process that begins a group of its own, as
/// a kept terminal's holder does, passes Ctrl+C over, and so would every program it starts.
#[cfg(windows)]
fn hears_interrupts() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: a plain call that only takes this process' own mark away.
    unsafe { SetConsoleCtrlHandler(None, 0) };
}

impl Terminal {
    /// Starts the shell. `wake` gets a signal after each chunk of output (a full channel means
    /// one is already pending, and that is the batching) and is closed once the shell exits.
    /// `guards`: an ssh pane's, made at time 0 = this spawn; they see the output from its first
    /// byte.
    pub fn spawn(
        size: WindowSize,
        spec: &SpawnSpec,
        theme: Theme,
        wake: async_channel::Sender<()>,
        guards: Option<SshGuards>,
    ) -> Result<Self> {
        crate::conpty::ensure();
        #[cfg(windows)]
        hears_interrupts();
        let pair = native_pty_system().openpty(pty_size(size))?;
        let child = pair.slave.spawn_command(spec.command(theme))?;
        drop(pair.slave);
        // Whatever fails from here on must not leave the shell running without a pane.
        let mut on_error = child.clone_killer();
        Remote::local(pair.master, child)
            .and_then(|pty| Self::start(pty, size, theme, wake, guards, false))
            .inspect_err(|_| {
                let _ = on_error.kill();
            })
    }

    /// A terminal on a program that runs elsewhere (#765): what `remote` brings is parsed and
    /// shown as a local pty's output, and the keys, sizes and the end go back through it. It
    /// answers no query: the holder's own terminal does.
    // shortcut: colour queries are answered from the theme the holder started with; send the
    // app's theme on to the holder if a program is seen to pick the wrong look after a change.
    pub fn remote(
        remote: Remote,
        size: WindowSize,
        theme: Theme,
        wake: async_channel::Sender<()>,
        guards: Option<SshGuards>,
    ) -> Result<Self> {
        Self::start(remote, size, theme, wake, guards, true)
    }

    /// A terminal whose program never started: it ends at once (exit code 1), so a pane that
    /// could not start keeps its place and can say why. It takes no key, so it shows no cursor.
    pub fn not_started(
        size: WindowSize,
        theme: Theme,
        wake: async_channel::Sender<()>,
    ) -> Result<Self> {
        crate::conpty::ensure();
        let pair = native_pty_system().openpty(pty_size(size))?;
        drop(pair.slave);
        let pty = Remote::local(pair.master, Box::new(NeverRan))?;
        let terminal = Self::start(pty, size, theme, wake, None, false)?;
        terminal.term.lock().unset_private_mode(NamedPrivateMode::ShowCursor.into());
        Ok(terminal)
    }

    /// A terminal for a pane whose program is still starting elsewhere (#862): no pty, no
    /// thread, it never ends and shows nothing. What the user types waits for the program
    /// ([`Terminal::take_typed`]), which hears the pane's size through `sized`.
    pub fn pending(
        size: WindowSize,
        theme: Theme,
        sized: impl Fn(WindowSize) + Send + 'static,
    ) -> Self {
        let (writer, typed) = mpsc::channel();
        // Nothing runs to ask, so nothing is answered.
        let (replier, _) = mpsc::sync_channel(0);
        let shared = Arc::new(Shared::new(writer, replier, size, theme, true, Before::default()));
        let term = Term::new(term_config(SCROLLBACK), &term_size(size), Listener(shared.clone()));
        Self {
            term: Arc::new(FairMutex::new(term)),
            shared,
            sizer: Box::new(sized),
            clearer: Some(Box::new(|_| {})),
            keeper: Box::new(|_| {}),
            killer: Box::new(NeverRan),
            pid: None,
            last_mouse: Mutex::new(None),
            search_text: Mutex::new(None),
            missed: Mutex::new(None),
            counted: Mutex::new(None),
            below: Mutex::default(),
            guard: Ending(None),
            typed: Some(Mutex::new(typed)),
            #[cfg(feature = "test-support")]
            sent: Mutex::default(),
            #[cfg(feature = "test-support")]
            flags: Mutex::default(),
        }
    }

    /// What the user typed into a [`Terminal::pending`] so far, for its program once it runs;
    /// nothing from any other terminal, whose program got it.
    pub fn take_typed(&self) -> Vec<u8> {
        let Some(typed) = &self.typed else { return Vec::new() };
        typed.lock().unwrap().try_iter().flatten().collect()
    }

    fn start(
        pty: Remote,
        size: WindowSize,
        theme: Theme,
        wake: async_channel::Sender<()>,
        guards: Option<SshGuards>,
        quiet: bool,
    ) -> Result<Self> {
        let Remote { mut reader, writer: input, child, before, .. } = pty;
        let (sizer, scrollback, clearer, mut child) =
            (pty.resize, pty.scrollback, pty.clear, child);
        let killer = child.clone_killer();
        let pid = child.process_id();
        // The user's bytes and the terminal's replies queue apart, so that only replies are ever
        // dropped; each write holds the input, so a reply never lands inside a paste.
        let pty_input = Arc::new(Mutex::new(input));
        let (writer, queued) = mpsc::channel::<Vec<u8>>();
        let (replier, replies) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_REPLIES);
        for (name, queue) in [("pty-writer", queued), ("pty-replies", replies)] {
            let input = pty_input.clone();
            thread::Builder::new().name(name.into()).spawn(move || {
                for bytes in queue {
                    if input.lock().unwrap().write_all(&bytes).is_err() {
                        break;
                    }
                }
            })?;
        }
        let guard = Ending(guards.map(|g| Guard::start(g, writer.clone())).transpose()?);
        let shared = Arc::new(Shared::new(writer, replier, size, theme, quiet, before));
        let config = term_config(shared.scrollback.load(Ordering::Relaxed));
        let term =
            Arc::new(FairMutex::new(Term::new(config, &term_size(size), Listener(shared.clone()))));

        let parsed = term.clone();
        let output = wake.clone();
        let reporter = shared.clone();
        let watcher = guard.0.clone();
        // Dropped when the reader ends: the exit waits for it (see below).
        let (read_all, reader_done) = mpsc::channel::<()>();
        thread::Builder::new().name("pty-reader".into()).spawn(move || {
            let _read_all = read_all;
            let mut text = Utf8Chunks::default();
            // shortcut: a synchronized update left open ends with the next output (`advance`), not
            // on its deadline by itself; add a timed read if a pane is seen to stall on one.
            let mut parser: Processor = Processor::new();
            let mut oscs = OscScanner::default();
            let mut marks = MarkCap::default();
            let hostname = hostname();
            let mut buf = vec![0; 64 * 1024];
            let mut bytes = Vec::with_capacity(buf.len());
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let found = oscs.feed(&buf[..n]);
                        let mut pulse = Vec::new();
                        for osc in &found {
                            match osc.number {
                                777 => pulse.push(osc.payload.clone()),
                                _ => reporter.take_osc(osc, &hostname),
                            }
                        }
                        let status = Replay::read(&found);
                        // Only an ssh pane's guard and an armed answer read the text.
                        if watcher.is_some() || reporter.answer.lock().unwrap().is_some() {
                            let chunk = text.decode(&buf[..n]);
                            if let Some(guard) = &watcher {
                                guard.on_output(&chunk);
                            }
                            reporter.watch_answer(&chunk);
                        }
                        reporter.look_servers(&buf[..n]);
                        let (cuts, notes) = (oscs.cuts(), &reporter.notes);
                        parser_bytes(&mut marks, notes, &buf[..n], cuts, &mut bytes);
                        keep_history(&reporter.keeps, &mut bytes);
                        let keys_of = marks.take_asked().then(|| pid.and_then(own_keys));
                        let mut term = parsed.lock();
                        let config = || reporter.config();
                        // A program that is gone left its keys behind: whoever prints now never
                        // asked for them, unless this chunk says so.
                        if keyboard_flags(*term.mode()) != 0 && reporter.keys(&term, pid) == 0 {
                            plain_keys(&parser, &mut term, &mut marks, config());
                        }
                        advance(&mut parser, &mut term, &bytes);
                        if let Some(of) = keys_of {
                            reporter.keys_of.store(of.unwrap_or(0), Ordering::Relaxed);
                        }
                        if pushes_go(&term, &marks) {
                            plain_keys(&parser, &mut term, &mut marks, config());
                        }
                        reporter.changed();
                        // Under the same lock: an attach's first paint and its replay have all of
                        // a chunk or none of it, and the tap the rest.
                        if status.line.is_some() || status.report.is_some() {
                            reporter.replay.lock().unwrap().note(status);
                        }
                        let mut tap = reporter.tap.lock().unwrap();
                        if tap.as_mut().is_some_and(|tap| !tap(&buf[..n])) {
                            *tap = None;
                        }
                        drop((tap, term));
                        // After the replay took them: a pane that takes a line finds its state's
                        // start there.
                        reporter.keep_pulse(pulse);
                        let _ = output.try_send(());
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            // No end mark is coming any more: what a synchronized update held back shows.
            if parser.sync_timeout().sync_timeout().is_some() {
                let mut term = parsed.lock();
                parser.stop_sync(&mut *term);
                reporter.changed();
                drop(term);
                let _ = output.try_send(());
            }
        })?;
        // ConPTY keeps the output pipe open after the shell has exited, so the reader may never
        // see the end: the exit is watched on its own.
        let ended = guard.0.clone();
        let exited = shared.clone();
        thread::Builder::new().name("pty-exit".into()).spawn(move || {
            if let Ok(status) = child.wait() {
                *exited.exit_code.lock().unwrap() = Some(status.exit_code());
            }
            // The program's last words are often still in the pipe (ssh's "Permission denied"):
            // they reach the screen and the guard's tail before the exit is told, so an auth
            // failure is read as one. Bounded: ConPTY may never end the reader.
            let _ = reader_done.recv_timeout(DRAIN_WAIT);
            // No prompt is coming any more: the password goes now.
            if let Some(guard) = ended {
                guard.end();
            }
            wake.close();
        })?;

        Ok(Self {
            term,
            shared,
            sizer,
            clearer,
            keeper: scrollback,
            killer,
            pid,
            last_mouse: Mutex::new(None),
            search_text: Mutex::new(None),
            missed: Mutex::new(None),
            counted: Mutex::new(None),
            below: Mutex::default(),
            guard,
            typed: None,
            #[cfg(feature = "test-support")]
            sent: Mutex::default(),
            #[cfg(feature = "test-support")]
            flags: Mutex::default(),
        })
    }

    /// A terminal whose program printed `output` and ended, read as a pty's output is: what a
    /// holder's terminal holds, for the tests of an attach. Its wake closes once it read all.
    #[cfg(any(test, feature = "test-support"))]
    pub fn printed(output: Vec<u8>, theme: Theme, wake: async_channel::Sender<()>) -> Result<Self> {
        let (read, all_read) = mpsc::channel();
        Self::printing(Before::default(), output, Some(read), all_read, theme, wake)
    }

    /// [`Terminal::printed`] as an app attached to a holder that knew `before`, its program
    /// running on.
    #[cfg(any(test, feature = "test-support"))]
    pub fn printed_on(
        before: Before,
        output: Vec<u8>,
        theme: Theme,
        wake: async_channel::Sender<()>,
    ) -> Result<Self> {
        let (runs, ended) = mpsc::channel();
        // Never dropped: the program never ends.
        std::mem::forget(runs);
        Self::printing(before, output, None, ended, theme, wake)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn printing(
        before: Before,
        output: Vec<u8>,
        read: Option<mpsc::Sender<()>>,
        ended: mpsc::Receiver<()>,
        theme: Theme,
        wake: async_channel::Sender<()>,
    ) -> Result<Self> {
        let remote = Remote {
            reader: Box::new(PrintedOutput(std::io::Cursor::new(output), read)),
            writer: Box::new(std::io::sink()),
            resize: Box::new(|_| {}),
            scrollback: Box::new(|_| {}),
            clear: Some(Box::new(|_| {})),
            child: Box::new(PrintedProgram(Mutex::new(ended))),
            before,
        };
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        Self::start(remote, size, theme, wake, None, false)
    }

    /// Shows `bytes` as if the program had printed them, what they say of a status too.
    #[cfg(any(test, feature = "test-support"))]
    pub fn feed_output(&self, bytes: &[u8]) {
        let (mut oscs, mut parsed) = (OscScanner::default(), Vec::new());
        let found = oscs.feed(bytes);
        for osc in found.iter().filter(|osc| osc.number == 7501) {
            self.shared.take_osc(osc, "");
        }
        let mut parser: Processor = Processor::new();
        parser_bytes(&mut MarkCap::default(), &self.shared.notes, bytes, oscs.cuts(), &mut parsed);
        let mut term = self.term.lock();
        parser.advance(&mut *term, &parsed);
        self.shared.changed();
        self.shared.look_servers(bytes);
        let status = Replay::read(&found);
        if status.line.is_some() || status.report.is_some() {
            self.shared.replay.lock().unwrap().note(status);
        }
        let lines = found.into_iter().filter(|osc| osc.number == 777).map(|osc| osc.payload);
        self.shared.keep_pulse(lines.collect());
    }

    /// What the user sent since the last call.
    #[cfg(feature = "test-support")]
    pub fn take_sent(&self) -> Vec<u8> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }

    /// Bytes the user sends (keys, a paste): the view jumps back to the bottom, as xterm's does.
    pub fn input(&self, bytes: &[u8]) {
        self.move_view(&mut self.term.lock(), Scroll::Bottom);
        // Esc and Ctrl+C, as they are and under the Kitty keyboard protocol (#1153).
        let key: Option<&[u8]> = match bytes {
            b"\x1b" | b"\x1b[27u" => Some(b"\x1b"),
            b"\x03" | b"\x1b[99;5u" => Some(b"\x03"),
            _ => None,
        };
        if let Some(key) = key {
            self.shared.replay.lock().unwrap().interrupt(key);
        }
        self.write(bytes);
    }

    /// What the user sends: keys, a paste, a wheel turn or a mouse report. The guards see it first.
    fn write(&self, bytes: &[u8]) {
        #[cfg(feature = "test-support")]
        self.sent.lock().unwrap().extend_from_slice(bytes);
        if let Some(guard) = &self.guard.0 {
            guard.on_user_input(bytes);
        }
        let _ = self.shared.writer.send(bytes.to_vec());
    }

    /// Pastes `text`: line breaks become the Enter a shell expects; inside bracketed paste the
    /// text cannot end the bracket early.
    pub fn paste(&self, text: &str) {
        self.input(paste_bytes(text, self.bracketed_paste()).as_bytes());
    }

    /// Whether the program turned bracketed paste on (DECSET 2004).
    pub fn bracketed_paste(&self) -> bool {
        self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn app_cursor(&self) -> bool {
        self.term.lock().mode().contains(TermMode::APP_CURSOR)
    }

    /// The Kitty keyboard protocol's flags the program in front turned on for the screen that shows
    /// (#1153): 0 while it did not (`trunkr_core::input::encode_for`).
    pub fn keyboard_flags(&self) -> u8 {
        #[cfg(feature = "test-support")]
        if let Some(flags) = *self.flags.lock().unwrap() {
            return flags;
        }
        self.shared.keys(&self.term.lock(), self.pid)
    }

    /// The program in front turned on `flags`, wherever this runs and whatever that is.
    #[cfg(feature = "test-support")]
    pub fn set_keyboard_flags(&self, flags: u8) {
        *self.flags.lock().unwrap() = Some(flags);
    }

    /// The pane got (`focused`) or lost the keyboard: told to a program that asked for it.
    pub fn report_focus(&self, focused: bool) {
        let report = focus_report(*self.term.lock().mode(), focused);
        if let Some(bytes) = report {
            self.write(bytes);
        }
    }

    /// Keeps `lines` of history from now on (`settings.scrollback`), here and in the pane's holder.
    pub fn set_scrollback(&self, lines: usize) {
        let mut term = self.term.lock();
        self.shared.scrollback.store(lines, Ordering::Relaxed);
        term.set_options(self.shared.config());
        self.shared.changed();
        drop(term);
        (self.keeper)(lines);
    }

    /// The cursor looks like this where the program asks for no other.
    pub fn set_cursor(&self, look: CursorLook) {
        let mut term = self.term.lock();
        *self.shared.cursor.lock().unwrap() = look;
        term.set_options(self.shared.config());
        self.shared.changed();
    }

    /// How many lines of history it keeps.
    pub fn scrollback(&self) -> usize {
        self.shared.scrollback.load(Ordering::Relaxed)
    }

    /// The logical line under visible cell (`col`, `row`), read off the grid: its links are looked
    /// for with the terminal unlocked.
    pub fn line_at(&self, col: usize, row: usize) -> Option<crate::link::LogicalLine> {
        crate::link::logical_line(&self.term.lock(), &self.shared.notes.lock().unwrap(), col, row)
    }

    /// Whether the cursor may blink: no program asked for a steady one.
    pub fn cursor_blinks(&self) -> bool {
        self.term.lock().cursor_style().blinking
    }

    /// A full-screen program is on (the alternate screen, which has no scrollback).
    pub fn alt_screen(&self) -> bool {
        self.term.lock().mode().contains(TermMode::ALT_SCREEN)
    }

    /// Scrolls by `lines` (positive = back into the scrollback), at most a screen at a time. On
    /// the alternate screen (a full-screen program, no scrollback) one turn of the wheel is one
    /// arrow key instead, however many lines it is: xterm.js's rule.
    pub fn scroll(&self, lines: i32) {
        let mut term = self.term.lock();
        let lines = clamp_scroll(lines, term.screen_lines());
        if lines == 0 {
            return;
        }
        match wheel_key(*term.mode(), lines) {
            Some(key) => {
                drop(term);
                self.write(key);
            }
            None => self.move_view(&mut term, Scroll::Delta(lines)),
        }
    }

    /// Shift+PageUp (`back`) / Shift+PageDown: a page through the scrollback, see [`scroll_page`].
    pub fn scroll_page(&self, back: bool) {
        let mut term = self.term.lock();
        self.place_in(&term);
        scroll_page(&mut term, back);
        self.stands(&term);
    }

    /// The view `offset` lines above the bottom, or as far up as there is text.
    pub fn scroll_to(&self, offset: usize) {
        let mut term = self.term.lock();
        let now = term.grid().display_offset();
        let by = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
        self.move_view(&mut term, Scroll::Delta(by(offset).saturating_sub(by(now))));
    }

    /// Whether the rows of the screen can be cleared ([`Clear::Rows`]): a holder says so to its app.
    pub fn clears_rows(&self) -> bool {
        self.clearer.is_some()
    }

    /// Where the program is on the screen, for [`trunkr_core::shell::clear_by`]; `None` where
    /// there is nothing to clear: under a full-screen program, and once it ended.
    pub fn cursor_at(&self) -> Option<CursorAt> {
        let ended = self.exit_code().is_some();
        let term = self.term.lock();
        if ended || term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let (start, prompt) = prompt_above(&term, &self.shared.notes.lock().unwrap());
        let line_start = term.grid().cursor.point == Point::new(start, Column(0));
        Some(CursorAt { line_start, prompt })
    }

    /// Empties the screen but for the line of the cursor, the prompt with what is typed there: that
    /// one goes to the top. All of the text stays in the scrollback.
    pub fn clear_screen(&self, how: Clear) {
        self.clear_selection();
        self.scroll_to(0);
        match how {
            Clear::CtrlL => self.input(b"\x0c"),
            Clear::Cls => {
                self.clears(how);
                // End and Ctrl+Home empty the line (an Esc in front of a letter is Alt with it);
                // what was typed there comes back behind the command.
                let typed = self.typed_line();
                self.input(format!("\x1b[F\x1b[1;5Hcls\r{typed}").as_bytes());
            }
            Clear::Rows => self.clears(how),
        }
    }

    /// This terminal's part of `how`, and that of whoever is between it and the program.
    pub fn clears(&self, how: Clear) {
        if let Some(clearer) = &self.clearer {
            clearer(how);
        }
        match how {
            Clear::CtrlL => {}
            Clear::Cls => *self.shared.keeps.lock().unwrap() = Some(Instant::now()),
            Clear::Rows => {
                let mut term = self.term.lock();
                let (start, prompt) = prompt_above(&term, &self.shared.notes.lock().unwrap());
                // The prompt above a program's lines is that of its own command.
                let running = term.grid().cursor.point == Point::new(start, Column(0));
                let up = prompt.filter(|_| !running).unwrap_or(0);
                push_out(&mut term, (start.0 - up).max(0) as usize);
                drop(term);
                self.shared.changed();
            }
        }
    }

    /// What is typed behind the prompt of the cursor's line.
    fn typed_line(&self) -> String {
        let term = self.term.lock();
        let (grid, cursor) = (term.grid(), term.grid().cursor.point);
        let (start, _) = prompt_above(&term, &self.shared.notes.lock().unwrap());
        let mut end = cursor.line;
        while end < term.bottommost_line()
            && grid[end][term.last_column()].flags.contains(Flags::WRAPLINE)
        {
            end += 1;
        }
        let line = term
            .bounds_to_string(Point::new(start, Column(0)), Point::new(end, term.last_column()));
        let line = line.replace(['\r', '\n'], "");
        trunkr_core::shell::typed_at(&line).to_owned()
    }

    /// Where the view stands in the text, and how much came below it since it was scrolled up.
    pub fn place(&self) -> Place {
        self.place_in(&self.term.lock())
    }

    fn place_in(&self, term: &Term<Listener>) -> Place {
        let grid = term.grid();
        let (offset, rows, history) =
            (grid.display_offset(), grid.screen_lines(), grid.history_size());
        let mut below = self.below.lock().unwrap();
        // The view keeps its text in place, so each new line puts it one further up.
        below.lines = (below.lines + offset.saturating_sub(below.offset)).min(offset);
        below.offset = offset;
        let alt = term.mode().contains(TermMode::ALT_SCREEN);
        Place { offset, history, rows, alt, below: below.lines }
    }

    /// Moves the view by the user's hand: the lines that came below it meanwhile are counted, and
    /// those it reaches are seen.
    fn move_view(&self, term: &mut Term<Listener>, scroll: Scroll) {
        self.place_in(term);
        term.scroll_display(scroll);
        self.stands(term);
    }

    /// The view was moved to where it is now.
    fn stands(&self, term: &Term<Listener>) {
        let offset = term.grid().display_offset();
        let mut below = self.below.lock().unwrap();
        *below = Below { offset, lines: below.lines.min(offset) };
    }

    /// The line that begins in `row`, counted from the oldest: without the blanks around it, and no
    /// more than a few rows of it. `None` when there is nothing in it.
    pub fn line_of(&self, row: usize) -> Option<String> {
        let term = self.term.lock();
        let first = term.topmost_line() + row;
        let end = term.bottommost_line().min(first + 4);
        let last = term.last_column();
        let mut line = first;
        while line < end && term.grid()[line][last].flags.contains(Flags::WRAPLINE) {
            line += 1;
        }
        let there = first <= term.bottommost_line();
        let text = there
            .then(|| term.bounds_to_string(Point::new(first, Column(0)), Point::new(line, last)))?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// A handle to look through the whole text off the UI thread.
    pub fn text(&self) -> Text {
        Text { term: self.term.clone(), shared: self.shared.clone() }
    }

    /// The text's count of changes: what was read of it holds while this stays.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Relaxed)
    }

    /// How many lines the view is scrolled back (a drag selection's scroll asks it, #893).
    pub fn display_offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    /// Who has the mouse: a program that asked for it, or (`Tracking::None`) the terminal.
    pub fn mouse_tracking(&self) -> Tracking {
        Tracking::of(*self.term.lock().mode())
    }

    /// Reports `event` to the program, if its mouse mode wants it; returns whether it was sent.
    pub fn report_mouse(&self, event: MouseEvent) -> bool {
        let bytes = {
            let term = self.term.lock();
            let mut last = self.last_mouse.lock().unwrap();
            let size = (term.columns(), term.screen_lines());
            mouse_bytes(*term.mode(), size, &event, &mut last)
        };
        match bytes {
            Some(bytes) => {
                self.write(&bytes);
                true
            }
            None => false,
        }
    }

    /// The terminal's state as bytes ([`crate::paint::first_paint`], then the status a pane on it
    /// shows as the OSCs that said it: #857) for `tap`, which `tap` turns into where the output
    /// from now on goes; it replaces the one before. `tap` runs under the terminal's lock, so no
    /// output falls between the two.
    ///
    /// shortcut: output that ended inside an escape sequence leaves its rest to show as text on
    /// the attached side, and what a synchronized update (DEC 2026) still held back is in neither
    /// the paint nor the stream, until the next redraw; keep the parser's unfinished bytes and the
    /// held ones if that is seen (look at a streaming Claude pane).
    pub fn attach(&self, tap: impl FnOnce(Vec<u8>) -> Tap) {
        let mut term = self.term.lock();
        let mut paint = crate::paint::first_paint(&mut term, &self.shared.notes.lock().unwrap());
        self.shared.replay.lock().unwrap().write(&mut paint);
        let tapped = tap(paint);
        *self.shared.tap.lock().unwrap() = Some(tapped);
    }

    /// The state a pane on this terminal shows and when it began (ms since the epoch), over every
    /// app that attached (#1185): as the output said it, not what a pane says itself (an Esc).
    pub fn state_since(&self) -> Option<(AgentState, u64)> {
        let replay = self.shared.replay.lock().unwrap();
        Some((replay.state()?, replay.since))
    }

    /// When the agent here was last put to work (ms since the epoch), over by now or not: by the time
    /// that came out of the pty, however late anybody looks. As it reports itself, or as Codex's
    /// title says it (`by_title`).
    pub fn worked_since(&self, by_title: bool) -> Option<u64> {
        if by_title {
            return *self.shared.spins.lock().unwrap();
        }
        self.shared.replay.lock().unwrap().worked
    }

    /// Which word of a program or an agent the status a pane on this terminal shows is, while that is
    /// a working or blocked one: a holder watches whether what said it still runs (#857).
    pub fn program_running(&self) -> Option<u64> {
        let replay = self.shared.replay.lock().unwrap();
        at_work(replay.state()).then_some(replay.reports)
    }

    /// What said word `report` ([`Self::program_running`]) ended: its status goes, as a pane's does
    /// (#759), unless another word came since. Else an agent that was ended by force would work or
    /// ask again in every app that attaches.
    pub fn program_ended(&self, report: u64) {
        let mut replay = self.shared.replay.lock().unwrap();
        if replay.reports == report {
            let was = replay.state();
            (replay.line, replay.report) = (None, None);
            replay.moved(was);
        }
    }

    /// The output goes to the parser alone again.
    pub fn detach(&self) {
        *self.shared.tap.lock().unwrap() = None;
    }

    /// The size it was started with or last resized to.
    pub fn size(&self) -> WindowSize {
        *self.shared.size.lock().unwrap()
    }

    /// The pane is `size` now. The size its program started in is no news to it, and a
    /// pseudoconsole told of it draws its screen again.
    pub fn resize(&self, size: WindowSize) {
        let before = std::mem::replace(&mut *self.shared.size.lock().unwrap(), size);
        if self.typed.is_none() && pty_size(before) == pty_size(size) {
            return;
        }
        // Under one lock: what the console draws for the new size is read into the new size.
        let mut term = self.term.lock();
        (self.sizer)(size);
        let prompt = cfg!(windows) && in_cmd(self.title().as_deref());
        self.place_in(&term);
        resize_term(&mut term, size, prompt);
        self.stands(&term);
        drop(term);
        self.shared.changed();
    }

    /// The visible part, coloured by the terminal's theme, the search's matches marked.
    pub fn frame(&self) -> Frame {
        let term = self.term.lock();
        let theme = &self.theme();
        match self.search_text.lock().unwrap().as_deref() {
            Some(text) => frame_with(&term, theme, &search::visible(&term, text)),
            None => frame(&term, theme),
        }
    }

    /// Ctrl+F: finds `text` after (`backwards`: before) the selection, selects it and scrolls it
    /// into view; every match on screen is marked from now on. `same`: the selection was found
    /// for this same text (Enter again), else the text changed (typing). Returns where it stands.
    pub fn search(&self, text: &str, backwards: bool, same: bool) -> search::Stand {
        *self.search_text.lock().unwrap() = (!text.is_empty()).then(|| text.to_owned());
        let mut term = self.term.lock();
        let changes = self.shared.changes.load(Ordering::Relaxed);
        let mut missed = self.missed.lock().unwrap();
        // Typed on from a text that found nothing, with nothing come since: nothing to read (#863).
        let known = missed.as_ref().is_some_and(|m| m.covers(text, changes));
        let current = search::selected(&term);
        let found = if text.is_empty() || known {
            None
        } else if backwards {
            search::previous(&term, text, current, same)
        } else {
            search::next(&term, text, current, same)
        };
        if !known {
            *missed =
                (found.is_none() && !text.is_empty()).then(|| search::Missed::new(text, changes));
        }
        drop(missed);
        match found {
            Some(m) => {
                let mut selection = Selection::new(SelectionType::Simple, m.start, Side::Left);
                selection.update(m.end, Side::Right);
                term.selection = Some(selection);
                let want = search::offset_to_show(&term, &m) as i32;
                let now = term.grid().display_offset() as i32;
                self.move_view(&mut term, Scroll::Delta(want - now));
                let mut counted = self.counted.lock().unwrap();
                let known = counted.take().filter(|c| c.covers(text, changes));
                let known = known.unwrap_or_else(|| search::Counted::new(&term, text, changes));
                counted.insert(known).stand(&m)
            }
            None => {
                term.selection = None;
                (None, 0)
            }
        }
    }

    /// The search bar closed: no marks, no selected match.
    pub fn end_search(&self) {
        *self.search_text.lock().unwrap() = None;
        *self.counted.lock().unwrap() = None;
        self.term.lock().selection = None;
    }

    /// Recolours the terminal: its next frame, and its answers when a program asks for a colour.
    pub fn set_theme(&self, theme: Theme) {
        retheme(&mut self.term.lock(), &self.shared, theme);
    }

    pub fn theme(&self) -> Theme {
        self.shared.theme()
    }

    /// The title the shell or program set (OSC 0/2), if any.
    pub fn title(&self) -> Option<String> {
        self.shared.title.lock().unwrap().clone()
    }

    /// `title` as the title until the program sets one (#807): what a pane's holder says its
    /// program set before this terminal attached. One the program set since is kept.
    pub fn seed_title(&self, title: Option<String>) {
        let mut now = self.shared.title.lock().unwrap();
        if now.is_none() {
            *now = title;
        }
    }

    /// The last text a program wrote to the clipboard (OSC 52) since the last call, if any.
    pub fn take_clipboard_write(&self) -> Option<String> {
        self.shared.clipboard.lock().unwrap().take()
    }

    /// The local folder the shell last reported (OSC 7), if any. Not checked to be a directory:
    /// ask that off the UI thread, the program picks the path.
    pub fn reported_cwd(&self) -> Option<PathBuf> {
        self.shared.cwd.lock().unwrap().clone()
    }

    /// When the shell last reported its folder: on Windows, where its prompt does, what it started
    /// before runs beside it.
    pub fn prompt_at(&self) -> Option<SystemTime> {
        *self.shared.prompt_at.lock().unwrap()
    }

    /// Whether the shell's last command failed; `None` where it said nothing since the last call
    /// (cmd, and a shell without its marks, never do).
    pub fn take_failed(&self) -> Option<bool> {
        self.shared.notes.lock().unwrap().take_ended()
    }

    /// Whether the reported folder changed since the last call.
    pub fn take_cwd_change(&self) -> bool {
        self.shared.cwd_changed.swap(false, Ordering::Relaxed)
    }

    /// Whether the output named a server of this computer since the last call, or said that a port
    /// is taken: which one is in the text.
    pub fn take_names_server(&self) -> bool {
        self.shared.names_server.swap(false, Ordering::Relaxed)
    }

    /// Arms a one-shot answer: the first output `watch` says yes to gets `reply` typed into the
    /// program, unless `within` has passed by then. It replaces one armed before.
    pub fn answer_once(&self, watch: Watch, reply: &[u8], within: Duration) {
        let answer = OnceAnswer::new(watch, reply.to_vec(), Instant::now() + within);
        *self.shared.answer.lock().unwrap() = Some(answer);
    }

    /// The Pulse lines the shell printed since the last call, oldest first: each the payload after
    /// `777;`, for `trunkr_pulse::parse_pulse_osc`. Untrusted, like all output.
    pub fn take_pulse_lines(&self) -> Vec<String> {
        std::mem::take(&mut *self.shared.pulse.lock().unwrap())
    }

    /// The status a program last reported (OSC 7501) since the last call, if any: parsed and
    /// checked (`trunkr_pulse::program`), not yet weighed against an agent's own.
    pub fn take_program_status(&self) -> Option<PulseInfo> {
        self.shared.program.lock().unwrap().take()
    }

    /// An SSH pane's last output, up to 2000 characters: where ssh says why it ended. `None`
    /// for a pane without guards.
    pub fn output_tail(&self) -> Option<String> {
        self.guard.0.as_ref().map(|g| g.tail())
    }

    /// An SSH pane still logging in: its init lines wait for the shell, so what the user typed
    /// so far answered the login (a host key, a password), as the guard read it.
    pub fn logging_in(&self) -> bool {
        self.guard.0.as_ref().is_some_and(|g| g.init_pending())
    }

    /// The program's process id; `None` when it never started.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The program's exit code, once it has ended (before `wake` closes).
    pub fn exit_code(&self) -> Option<u32> {
        *self.shared.exit_code.lock().unwrap()
    }

    /// Starts a selection at a visible cell; `right_half` = the pointer is on the cell's right
    /// half. `click_count` 2 selects a word, 3 a line.
    pub fn select_start(&self, col: usize, row: usize, right_half: bool, click_count: usize) {
        let mut term = self.term.lock();
        let point = self.clamp(&term, col, row);
        let kind = match click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        term.selection = Some(Selection::new(kind, point, side(right_half)));
    }

    pub fn select_to(&self, col: usize, row: usize, right_half: bool) {
        let mut term = self.term.lock();
        let point = self.clamp(&term, col, row);
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side(right_half));
        }
    }

    /// Selects all of the text, the scrollback's too, up to its last line.
    pub fn select_all(&self) {
        let mut term = self.term.lock();
        let grid = term.grid();
        let mut last = term.bottommost_line();
        while last > grid.cursor.point.line && grid[last].is_clear() {
            last = Line(last.0 - 1);
        }
        let ends =
            (Point::new(term.topmost_line(), Column(0)), Point::new(last, term.last_column()));
        let mut selection = Selection::new(SelectionType::Simple, ends.0, Side::Left);
        selection.update(ends.1, Side::Right);
        term.selection = Some(selection);
    }

    /// The last `lines` rows of output, see [`tail_text`].
    pub fn tail_text(&self, lines: usize) -> String {
        tail_text(&self.term.lock(), lines)
    }

    /// The screen's rows as text from their first column, top to bottom: the program's screen
    /// whatever the view's scroll, a wrapped row on its own.
    pub fn screen_rows(&self) -> Vec<String> {
        let term = self.term.lock();
        let rows = i32::try_from(term.screen_lines()).unwrap_or(0);
        let row = |line: Line| {
            let mut last = term.last_column();
            // The gap a wide character left at the end when it went to the next row: the text ends
            // before it, or alacritty adds a character of the row above.
            if term.grid()[line][last].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                last = Column(last.0.saturating_sub(1));
            }
            term.bounds_to_string(Point::new(line, Column(0)), Point::new(line, last))
        };
        (0..rows).map(|i| row(Line(i))).collect()
    }

    /// The selected text, `None` when nothing (or only an empty range) is selected.
    pub fn selection_text(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|s| !s.is_empty())
    }

    /// The cell on the screen where the marked text ends, or the edge it lies beyond.
    pub fn selection_end(&self) -> Option<(usize, usize)> {
        let term = self.term.lock();
        let end = term.selection.as_ref()?.to_range(&term)?.end;
        let last = term.screen_lines() as i32 - 1;
        let row = (end.line.0 + term.grid().display_offset() as i32).clamp(0, last);
        Some((end.column.0, row as usize))
    }

    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    fn clamp(&self, term: &Term<Listener>, col: usize, row: usize) -> Point {
        let col = col.min(term.columns().saturating_sub(1));
        let row = row.min(term.screen_lines().saturating_sub(1));
        viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col)))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // A closed pane takes its shell with it: TerminateProcess on Windows.
        // shortcut: on Unix portable-pty only sends SIGHUP, which a shell that ignores HUP survives.
        let _ = self.killer.kill();
    }
}

/// A page back (`back`) or forward: a screen less one line, xterm.js's `scrollLines(rows - 1)`.
fn scroll_page<T: EventListener>(term: &mut Term<T>, back: bool) {
    let page = term.screen_lines().saturating_sub(1).max(1) as i32;
    term.scroll_display(Scroll::Delta(if back { page } else { -page }));
}

/// `lines` limited to one screen either way. Windows reports the "one screen at a time" wheel
/// setting as u32::MAX lines, which would overflow alacritty's scroll offset.
fn clamp_scroll(lines: i32, screen_lines: usize) -> i32 {
    let screen = i32::try_from(screen_lines).unwrap_or(i32::MAX).max(1);
    lines.clamp(-screen, screen)
}

fn side(right_half: bool) -> Side {
    if right_half { Side::Right } else { Side::Left }
}

fn paste_bytes(text: &str, bracketed: bool) -> String {
    // Outside bracketed paste a line break is Enter. One line loses the breaks at its end, so it
    // never runs by itself: what a program put in the clipboard
    // waits for the user's Enter (#499). Several lines were asked about first.
    let one_line = !bracketed && !needs_multiline_paste_warning(text);
    let text = if one_line { text.trim_end_matches(['\r', '\n']) } else { text };
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // As alacritty does: without ESC no end marker can close the bracket early (the rest would
        // run as typed commands), and some shells end a bracketed paste on ^C.
        let text = text.replace(['\x1b', '\x03'], "");
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text
    }
}

fn pty_size(size: WindowSize) -> PtySize {
    PtySize {
        rows: size.num_lines,
        cols: size.num_cols,
        pixel_width: size.num_cols.saturating_mul(size.cell_width),
        pixel_height: size.num_lines.saturating_mul(size.cell_height),
    }
}

fn term_size(size: WindowSize) -> TermSize {
    TermSize::new(size.num_cols.into(), size.num_lines.into())
}

/// Resizes the terminal and keeps on the screen what fits there. `prompt`: cmd reads a line in it
/// ([`in_cmd`]), so the cursor stays on the row the console has it on ([`console_row`]).
fn resize_term<T: EventListener>(term: &mut Term<T>, size: WindowSize, prompt: bool) {
    // A full-screen program, or one that draws its own input as an agent does (it takes pastes),
    // asks where the cursor is once it hears of the size: its pane fills up from the scrollback.
    let own = TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE;
    let row = (prompt && !term.mode().intersects(own)).then(|| console_row(term, size));
    fit(term, size);
    let Some(row) = row else { return };
    let above = usize::try_from(term.grid().cursor.point.line.0 - row).unwrap_or(0);
    if above > 0 {
        push_out(term, above);
    }
}

/// Whether cmd reads the lines typed here, or a program it started may: by the title, which is
/// cmd's own path at its prompt and `<path> - <command>` while a command runs. Not PowerShell in
/// a cmd: it remembers the row of its prompt over a resize, and stands right once the rows a lower
/// pane pushed out are back.
fn in_cmd(title: Option<&str>) -> bool {
    let title = title.unwrap_or_default().to_ascii_lowercase();
    let (shell, command) = title.split_once(" - ").unwrap_or((&title, ""));
    let powershell = command.starts_with("powershell") || command.starts_with("pwsh");
    shell.ends_with("cmd.exe") && !powershell
}

/// The row the Windows console has its cursor on once it is `size`. It has no scrollback: a higher
/// or wider one gets blank rows at its bottom, never old ones at its top. It asks the terminal
/// where the cursor went, but only at the program's next call, and cmd makes none while it reads a
/// line: what is typed then shows on the row the console thinks it is on.
fn console_row<T>(term: &Term<T>, size: WindowSize) -> i32 {
    let grid = term.grid();
    let (lines, columns) = (grid.screen_lines(), grid.columns());
    // The screen alone, as the console has it, with room for every row it wraps into.
    let config = term_config(lines * columns);
    let mut screen = Term::new(config, &TermSize::new(columns, lines), VoidListener);
    for line in (0..lines as i32).map(Line) {
        screen.grid_mut()[line] = grid[line].clone();
    }
    screen.grid_mut().cursor = grid.cursor.clone();
    fit(&mut screen, size);
    screen.grid().cursor.point.line.0
}

/// How far above the line of the cursor its prompt may begin, for one of several rows.
const PROMPT_ROWS: i32 = 3;

/// The first row of the cursor's own line, and how many rows above it the shell marked the
/// beginning of a prompt.
fn prompt_above<T: EventListener>(term: &Term<T>, notes: &Notes) -> (Line, Option<i32>) {
    let (grid, last) = (term.grid(), term.last_column());
    let mut row = grid.cursor.point.line;
    while row > Line(0) && grid[Line(row.0 - 1)][last].flags.contains(Flags::WRAPLINE) {
        row = Line(row.0 - 1);
    }
    let up =
        (0..=PROMPT_ROWS.min(row.0)).find(|up| prompt_in(term, notes, Line(row.0 - up)).is_some());
    (row, up)
}

/// Moves the top `rows` rows into the scrollback, the cursor and the selection with the text.
fn push_out<T: EventListener>(term: &mut Term<T>, rows: usize) {
    let screen = Line(0)..Line(term.screen_lines() as i32);
    if let Some(selection) = term.selection.take() {
        term.selection = selection.rotate(term, &screen, rows as i32);
    }
    let grid = term.grid_mut();
    grid.scroll_up(&screen, rows);
    grid.cursor.point.line -= rows;
    grid.saved_cursor.point.line = (grid.saved_cursor.point.line - rows).max(Line(0));
}

/// Resizes the terminal. A narrower screen wraps its rows and pushes as many out of its top,
/// however free it is under the cursor: an idle shell lost the first half of its prompt that way,
/// and all of it once the pane got wider again. So those rows come back while the ones under the
/// cursor are blank.
fn fit<T: EventListener>(term: &mut Term<T>, size: WindowSize) {
    let before = term.grid().history_size();
    term.resize(term_size(size));
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let grid = term.grid();
    let (lines, cursor) = (grid.screen_lines(), grid.cursor.point.line.0);
    let blank = (cursor + 1..lines as i32).rev().take_while(|l| grid[Line(*l)].is_clear()).count();
    let back = grid.history_size().saturating_sub(before).min(blank);
    if back > 0 {
        // More rows take them out of the scrollback, and as many blank ones go at the bottom.
        term.resize(TermSize::new(size.num_cols.into(), lines + back));
        term.resize(term_size(size));
    }
}

/// Where program `cmd` is on the `PATH` a pane's program gets, which has what was installed while
/// this app runs, else on this process's own; absolute folders only (`find_in_path`). On Windows
/// only `.exe` is tried, not all of `PATHEXT` (a dozen extensions on a developer's PC, each a file
/// check per folder): what is looked up here is started directly, and only an `.exe` can be. This
/// computer's folders come first, and [`SERVERS_WITHIN`] is all that a server has to answer for its
/// own.
pub fn which(cmd: &str) -> Option<PathBuf> {
    // A debug build's run in a home of its own brings its programs on its own `PATH`.
    let alone = cfg!(debug_assertions) && std::env::var_os("TRUNKR_TEST_HOME").is_some();
    let panes = if alone { None } else { pane_path() };
    let paths = [panes, std::env::var("PATH").ok()];
    which_in(cmd, paths, on_network, is_program, SERVERS_WITHIN)
}

/// How long a program is looked for in the `PATH`'s folders on other computers. The UI's thread
/// waits that long, once a minute at most (the caller's cache).
const SERVERS_WITHIN: Duration = Duration::from_millis(300);

/// [`which`] in `paths`, the first one first: `far` says of a folder that it is on another
/// computer, `is_program` looks whether a program is there, on a thread of its own in those.
fn which_in(
    cmd: &str,
    paths: [Option<String>; 2],
    far: impl Fn(&Path) -> bool,
    is_program: impl Fn(&Path) -> bool + Send + 'static,
    within: Duration,
) -> Option<PathBuf> {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let mut folders: Vec<&str> = Vec::new();
    for folder in paths.iter().flatten().flat_map(|path| path.split(separator)) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    let (far, near): (Vec<&str>, Vec<&str>) =
        folders.into_iter().partition(|folder| far(Path::new(folder.trim_matches('"'))));
    let (far, near) = (far.join(separator), near.join(separator));
    if let Some(found) = find_in_path(cmd, &near, Some(".exe"), cfg!(windows), &is_program) {
        return Some(found);
    }
    if far.is_empty() {
        return None;
    }
    let (cmd, (send, found)) = (cmd.to_owned(), mpsc::channel());
    let look = move || {
        let _ = send.send(find_in_path(&cmd, &far, Some(".exe"), cfg!(windows), is_program));
    };
    let thread = thread::Builder::new().name("far-path".into()).spawn(look);
    thread.ok().and_then(|_| found.recv_timeout(within).ok()?)
}

/// The `PATH` a pane's program gets: on Windows the registry's, so what was installed after the
/// app's start is on it, elsewhere this process's.
pub fn pane_path() -> Option<String> {
    let base = CommandBuilder::new("");
    base.get_env("PATH").map(|path| path.to_string_lossy().into_owned())
}

/// Whether `path` is a file that can be started: executable, where files have such a bit.
pub fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        // Store installs (pwsh) are app execution aliases; `is_file` takes them.
        path.is_file()
    }
}

/// The program of [`Terminal::not_started`].
#[derive(Clone, Debug)]
struct NeverRan;

impl ChildKiller for NeverRan {
    fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(NeverRan)
    }
}

impl Child for NeverRan {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Ok(Some(ExitStatus::with_exit_code(1)))
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        Ok(ExitStatus::with_exit_code(1))
    }

    fn process_id(&self) -> Option<u32> {
        None
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

/// What the program of [`Terminal::printed`] printed: at its end, the program ends.
#[cfg(any(test, feature = "test-support"))]
struct PrintedOutput(std::io::Cursor<Vec<u8>>, Option<mpsc::Sender<()>>);

#[cfg(any(test, feature = "test-support"))]
impl Read for PrintedOutput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        if n == 0 {
            drop(self.1.take());
        }
        Ok(n)
    }
}

/// The program of [`Terminal::printed`]: it ends once all it printed was read, so its end never
/// comes before its output, however late the reader runs.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
struct PrintedProgram(Mutex<mpsc::Receiver<()>>);

#[cfg(any(test, feature = "test-support"))]
impl ChildKiller for PrintedProgram {
    fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(NeverRan)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Child for PrintedProgram {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Ok(None)
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        // Disconnected once the output's end was read.
        let _ = self.0.get_mut().unwrap().recv();
        Ok(ExitStatus::with_exit_code(0))
    }

    fn process_id(&self) -> Option<u32> {
        None
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

/// What a shell is started as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnSpec {
    /// An absolute path: a bare name would be searched for in our own working directory first
    /// (Trunkr #761).
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// On top of the app's own environment: `Some` sets a variable, `None` removes it.
    pub env: Vec<(String, Option<String>)>,
}

impl SpawnSpec {
    /// The command for a shell in `theme`: its programs learn whether the background is dark or
    /// light from `COLORFGBG` (#682), besides asking the terminal (OSC 11). The spec's own
    /// environment comes last and wins.
    fn command(&self, theme: Theme) -> CommandBuilder {
        let mut cmd = CommandBuilder::new(&self.program);
        cmd.args(&self.args);
        cmd.cwd(&self.cwd);
        cmd.env("COLORFGBG", theme.colorfgbg());
        for (key, value) in &self.env {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            }
        }
        cmd
    }
}

/// The last `lines` lines of `term`'s output as text: a line wrapped over several rows comes back
/// whole and counts once, the scrollback counts and the view's scroll does not, and the empty rows
/// under the last output are left out. alacritty's own copy does the rows (wide characters, tabs,
/// combining marks, trailing blanks).
fn tail_text<T: EventListener>(term: &Term<T>, lines: usize) -> String {
    let grid = term.grid();
    let (top, mut end) = (term.topmost_line(), term.bottommost_line());
    while end > top && grid[end].line_length() == Column(0) {
        end -= 1;
    }
    let wrapped = |line: Line| grid[line][term.last_column()].flags.contains(Flags::WRAPLINE);
    let (mut start, mut count) = (end, 1);
    while start > top {
        let above = start - 1;
        if !wrapped(above) {
            if count >= lines {
                break;
            }
            count += 1;
        }
        start = above;
    }
    term.bounds_to_string(Point::new(start, Column(0)), Point::new(end, term.last_column()))
}

#[cfg(test)]
mod tests {
    use super::{
        AgentState, Arc, Before, Config, Cut, Listener, MAX_PULSE_LINES, MAX_QUEUED_REPLIES,
        MarkCap, NamedColor, NeverRan, Osc, OscScanner, Processor, Remote, Replay, Shared, Term,
        Terminal, WindowSize, advance, clamp_scroll, focus_report, in_cmd, mouse_bytes, mpsc,
        parser_bytes, paste_bytes, resize_term, retheme, scroll_page, tail_text, term_config,
        term_size, wheel_key, which_in,
    };
    use crate::frame::frame;
    use crate::marks::{MAX_MARKS, MAX_PUSHES};
    use crate::mouse::{Action, Button, MouseEvent};
    use crate::notes::{Notes, prompt_in};
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::Duration;
    use trunkr_core::palette::{Rgb, Theme, ThemeId};

    /// A terminal without a shell: what it answers lands in the returned channel.
    fn term(theme: ThemeId) -> (Term<Listener>, Arc<Shared>, mpsc::Receiver<Vec<u8>>) {
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        let (writer, _) = mpsc::channel();
        let (replier, replies) = mpsc::sync_channel(MAX_QUEUED_REPLIES);
        let shared = Arc::new(Shared::new(
            writer,
            replier,
            size,
            *theme.terminal(),
            false,
            Before::default(),
        ));
        let term = Term::new(term_config(10_000), &term_size(size), Listener(shared.clone()));
        (term, shared, replies)
    }

    /// A prompt that no longer fits its pane stays whole on the screen while there is room, and is
    /// one row again once the pane is as wide as before. A full screen still scrolls.
    #[test]
    fn a_wrapped_prompt_stays_on_the_screen_when_the_pane_gets_narrower() {
        for prompt in [false, true] {
            wrapped_prompt(|term, size| resize_term(term, size, prompt));
        }
    }

    fn wrapped_prompt(resize_term: impl Fn(&mut Term<Listener>, WindowSize)) {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let wide = WindowSize { num_cols: 80, num_lines: 6, cell_width: 8, cell_height: 17 };
        let narrow = WindowSize { num_cols: 30, ..wide };
        resize_term(&mut term, wide);
        let prompt = format!("PS C:\\{}> ", "folder\\".repeat(6));
        feed(&mut term, format!("one\r\n{prompt}").as_bytes());
        let start = rows(&term);
        assert_eq!((&*start.0[1], start.1, start.2), (prompt.trim_end(), 1, 0));
        for _ in 0..2 {
            resize_term(&mut term, narrow);
            let (seen, cursor, history) = rows(&term);
            assert_eq!((&*seen[0], seen[1..3].concat(), cursor, history), {
                ("one", prompt.trim_end().to_owned(), 2, 0)
            });
            resize_term(&mut term, wide);
            assert_eq!(rows(&term), start);
        }
        // The prompt on the last row: what wraps goes out of the top.
        feed(&mut term, format!("\x1b[2J\x1b[H{}{prompt}", "x\r\n".repeat(5)).as_bytes());
        resize_term(&mut term, narrow);
        let (seen, cursor, _) = rows(&term);
        assert_eq!((seen[4..6].concat(), cursor), (prompt.trim_end().to_owned(), 5));
    }

    /// The screen's rows, the cursor's row and how many are in the scrollback.
    fn rows(term: &Term<Listener>) -> (Vec<String>, i32, usize) {
        let grid = term.grid();
        let row = |l| (0..grid.columns()).map(move |c| grid[Line(l)][Column(c)].c);
        let rows = (0..grid.screen_lines() as i32).map(|l| row(l).collect::<String>());
        let rows: Vec<_> = rows.map(|r| r.trim_end().to_owned()).collect();
        (rows, grid.cursor.point.line.0, grid.history_size())
    }

    /// What the pinned console wrote for `echo HI` typed at cmd's prompt, after its pane was made
    /// lower and higher again, or narrower and wider again: on the row the prompt stands on, not
    /// in the old output. The rows the smaller pane pushed out stay in the scrollback.
    #[test]
    fn what_is_typed_at_cmds_prompt_stands_there_after_the_pane_grew() {
        let long = "the quick brown fox jumps over the lazy dog again and again";
        let size = |num_cols, num_lines| WindowSize {
            num_cols,
            num_lines,
            cell_width: 8,
            cell_height: 17,
        };
        let cases: [(_, _, _, &[u8]); 2] = [
            (size(60, 20), size(60, 8), "", b"\x1b[8;2Hecho HI\x1b[8;9H"),
            (size(100, 20), size(50, 20), long, b"\x1b[11;2Hecho HI\x1b[11;9H"),
        ];
        for (full, small, text, typed) in cases {
            let (mut term, _, _) = term(ThemeId::Graphite);
            resize_term(&mut term, full, true);
            let line = |n| format!("line {n} {text}").trim_end().to_owned();
            let out: String = (1..=40).map(|n| line(n) + "\r\n").collect();
            feed(&mut term, format!("{out}\r\n>").as_bytes());
            resize_term(&mut term, small, true);
            resize_term(&mut term, full, true);
            feed(&mut term, typed);
            let (seen, cursor, _) = rows(&term);
            let at = cursor as usize;
            assert_eq!(seen[at], ">echo HI", "{seen:#?}");
            assert_eq!(seen[at - 2], line(40), "no row of the output is written over");
            assert!(seen[at + 1..].iter().all(String::is_empty), "{seen:#?}");
            let all = tail_text(&term, 100);
            let lines: Vec<_> =
                (1..=40).map(line).chain([String::new(), ">echo HI".into()]).collect();
            assert_eq!(all.lines().collect::<Vec<_>>(), lines);
        }
    }

    /// A selection stands on its text while cmd's prompt keeps its row, and a program that draws
    /// its own input fills the grown pane from the scrollback, as PowerShell does (which stands
    /// on the same row again once the pane is as high as before).
    #[test]
    fn only_cmds_prompt_keeps_its_row_in_a_grown_pane() {
        let full = WindowSize { num_cols: 60, num_lines: 20, cell_width: 8, cell_height: 17 };
        let low = WindowSize { num_lines: 8, ..full };
        let out: String = (1..=40).map(|n| format!("line {n}\r\n")).collect();
        for (before, prompt, row) in [("", true, 7), ("\x1b[?2004h", true, 19), ("", false, 19)] {
            let (mut term, _, _) = term(ThemeId::Graphite);
            resize_term(&mut term, full, prompt);
            feed(&mut term, format!("{before}{out}>").as_bytes());
            let start = rows(&term);
            resize_term(&mut term, low, prompt);
            let at = Point::new(Line(6), Column(0));
            let mut selection = Selection::new(SelectionType::Simple, at, Side::Left);
            selection.update(Point::new(Line(6), Column(6)), Side::Right);
            term.selection = Some(selection);
            assert_eq!(term.selection_to_string().as_deref(), Some("line 40"));
            resize_term(&mut term, full, prompt);
            assert_eq!(rows(&term).1, row, "{before:?} {prompt}");
            assert_eq!(term.selection_to_string().as_deref(), Some("line 40"));
            assert_eq!(rows(&term) == start, row == 19);
        }
    }

    #[test]
    fn cmd_is_known_by_its_title() {
        let cmd = r"C:\Windows\System32\cmd.exe";
        let mut run = vec![cmd.to_owned(), format!("Administrator: {cmd}")];
        run.extend(["set  /p x=what: ", "python"].map(|command| format!("{cmd} - {command}")));
        assert!(run.iter().all(|title| in_cmd(Some(title))));
        let others = ["powershell  -NoLogo", "pwsh"].map(|command| format!("{cmd} - {command}"));
        assert!(!others.iter().any(|title| in_cmd(Some(title))));
        for title in [None, Some(""), Some("Windows PowerShell"), Some("my own - cmd.exe")] {
            assert!(!in_cmd(title), "{title:?}");
        }
    }

    fn feed(term: &mut Term<Listener>, bytes: &[u8]) {
        let mut parser: Processor = Processor::new();
        parser.advance(term, bytes);
    }

    fn answer(
        term: &mut Term<Listener>,
        replies: &mpsc::Receiver<Vec<u8>>,
        query: &[u8],
    ) -> String {
        feed(term, query);
        String::from_utf8(replies.try_recv().expect("an answer")).unwrap()
    }

    /// #439: what an agent reads back of a pane it started: the last lines, scrollback too, the
    /// view's scroll ignored, no empty rows under the output; a wrapped line whole, once.
    #[test]
    fn the_tail_is_the_last_lines_of_output_whatever_the_view_shows() {
        let (fresh, _, _) = term(ThemeId::Graphite);
        assert_eq!(tail_text(&fresh, 5), "");
        let (mut term, _, _) = term(ThemeId::Graphite);
        let out: String = (1..=40).map(|n| format!("line {n}   \r\n")).collect();
        feed(&mut term, out.as_bytes());
        assert_eq!(tail_text(&term, 3), "line 38\nline 39\nline 40");
        term.scroll_display(alacritty_terminal::grid::Scroll::Delta(10));
        assert_eq!(tail_text(&term, 2), "line 39\nline 40", "the view scrolled up");
        assert_eq!(tail_text(&term, 100).lines().count(), 40, "no more than there is");
        // 80 columns: a 100-character path wraps onto a second row, and comes back as one line.
        let path = format!("src/{}/main.rs:12:5", "a".repeat(84));
        feed(&mut term, format!("{path}\r\n\u{4E2D}e\u{301}\r\n").as_bytes());
        assert_eq!(tail_text(&term, 2), format!("{path}\n\u{4E2D}e\u{301}"));
        assert_eq!(tail_text(&term, 3).lines().next(), Some("line 40"), "the wrap counts once");
    }

    /// #862: a pane's terminal while its program starts runs nothing, never ends, takes a new
    /// size, and keeps what the user types for the program, once.
    #[test]
    fn a_pending_terminal_keeps_what_is_typed_for_its_program() {
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        let sizes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let told = sizes.clone();
        let sized = move |size: WindowSize| told.lock().unwrap().push(size.num_cols);
        let pending = Terminal::pending(size, *ThemeId::Graphite.terminal(), sized);
        assert_eq!((pending.pid(), pending.exit_code()), (None, None));
        pending.input(b"ls");
        pending.input(b" -l\r");
        assert_eq!(pending.take_typed(), b"ls -l\r");
        assert!(pending.take_typed().is_empty(), "taken once");
        for num_cols in [size.num_cols, 100] {
            pending.resize(WindowSize { num_cols, ..size });
        }
        assert_eq!(pending.size().num_cols, 100);
        assert_eq!(*sizes.lock().unwrap(), [size.num_cols, 100], "its program hears each");
        assert_eq!(pending.exit_code(), None, "it never ends");
        let (wake, _woken) = async_channel::bounded(1);
        let other = Terminal::not_started(size, *ThemeId::Graphite.terminal(), wake).unwrap();
        other.input(b"x");
        assert!(other.take_typed().is_empty(), "only a pending terminal keeps keys");
        assert!(other.frame().cursor.is_none(), "a cursor where nothing can be typed");
    }

    /// #765: a terminal on a holder answers no query (the holder's own terminal does, attached or
    /// not), so the program gets one answer.
    #[test]
    fn a_terminal_on_a_holder_answers_no_query() {
        let query = Osc { number: 7501, payload: "?".into() };
        let (mut term, shared, replies) = term(ThemeId::Graphite);
        *shared.tap.lock().unwrap() = Some(Box::new(|_: &[u8]| true));
        feed(&mut term, b"\x1b[6n");
        assert!(replies.try_recv().is_ok(), "a holder's own terminal answers while attached");
        shared.take_osc(&query, "box");
        assert!(replies.try_recv().is_ok(), "the 7501 query too");
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        let (writer, _) = mpsc::channel();
        let (replier, replies) = mpsc::sync_channel(MAX_QUEUED_REPLIES);
        let quiet = Arc::new(Shared::new(
            writer,
            replier,
            size,
            *ThemeId::Graphite.terminal(),
            true,
            Before::default(),
        ));
        let mut term = Term::new(term_config(10_000), &term_size(size), Listener(quiet.clone()));
        feed(&mut term, b"\x1b[6n\x1b]11;?\x07\x1b[c\x1b[14t");
        quiet.take_osc(&query, "box");
        assert!(replies.try_recv().is_err(), "the holder's terminal answers those");
    }

    /// #765: `Terminal::remote` is a terminal on a holder: it answers no query, where the same
    /// terminal on a local end would.
    #[test]
    fn a_remote_terminal_leaves_the_answers_to_the_holder() {
        struct Sink(mpsc::Sender<Vec<u8>>);
        impl std::io::Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.0.send(bytes.to_vec());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let answers = |quiet: bool| {
            let (sent, got) = mpsc::channel();
            let remote = Remote {
                reader: Box::new(std::io::Cursor::new(b"\x1b[6n".to_vec())),
                writer: Box::new(Sink(sent)),
                resize: Box::new(|_: WindowSize| {}),
                scrollback: Box::new(|_| {}),
                clear: Some(Box::new(|_| {})),
                child: Box::new(NeverRan),
                before: Before::default(),
            };
            let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
            let (wake, _woken) = async_channel::bounded(1);
            let term =
                Terminal::start(remote, size, *ThemeId::Graphite.terminal(), wake, None, quiet)
                    .unwrap();
            let wait = std::time::Duration::from_millis(if quiet { 500 } else { 10_000 });
            let answered = got.recv_timeout(wait).is_ok();
            drop(term);
            answered
        };
        assert!(answers(false), "a local end's terminal answers");
        assert!(!answers(true), "a holder's terminal does");
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        let (wake, _woken) = async_channel::bounded(1);
        let remote = Remote {
            reader: Box::new(std::io::Cursor::new(Vec::new())),
            writer: Box::new(std::io::sink()),
            resize: Box::new(|_: WindowSize| {}),
            scrollback: Box::new(|_| {}),
            clear: Some(Box::new(|_| {})),
            child: Box::new(NeverRan),
            before: Before::default(),
        };
        let term =
            Terminal::remote(remote, size, *ThemeId::Graphite.terminal(), wake, None).unwrap();
        assert!(term.shared.quiet, "remote is the quiet one");
    }

    #[test]
    fn color_queries_answer_from_the_terminals_theme() {
        let (mut term, shared, replies) = term(ThemeId::Light);
        let background = answer(&mut term, &replies, b"\x1b]11;?\x07");
        assert!(background.contains("rgb:f4f4/f4f4/f3f3"), "{background:?}");
        retheme(&mut term, &shared, *ThemeId::Dracula.terminal());
        let background = answer(&mut term, &replies, b"\x1b]11;?\x07");
        assert!(background.contains("rgb:2828/2a2a/3636"), "{background:?}");
        let foreground = answer(&mut term, &replies, b"\x1b]10;?\x07");
        assert!(foreground.contains("rgb:f8f8/f8f8/f2f2"), "{foreground:?}");
        // OSC 4: Dracula's own red, not the shared dark palette's.
        let red = answer(&mut term, &replies, b"\x1b]4;1;?\x07");
        assert!(red.contains("rgb:ffff/5555/5555"), "{red:?}");
    }

    /// #815: a theme file's colours, which none of the ten has, answer a program's questions.
    #[test]
    fn a_theme_no_builtin_has_answers_colour_queries() {
        let (mut term, shared, replies) = term(ThemeId::Graphite);
        let own = Theme { background: Rgb::hex(0x010203), ..*ThemeId::Graphite.terminal() };
        retheme(&mut term, &shared, own);
        let background = answer(&mut term, &replies, b"\x1b]11;?\x07");
        assert!(background.contains("rgb:0101/0202/0303"), "{background:?}");
        assert_eq!(shared.theme(), own);
    }

    #[test]
    fn replies_a_program_does_not_read_are_dropped_past_the_cap() {
        let (mut term, _, replies) = term(ThemeId::Graphite);
        // Cursor position queries from a program that never reads its input.
        feed(&mut term, &b"\x1b[6n".repeat(MAX_QUEUED_REPLIES + 10));
        assert_eq!(replies.try_iter().count(), MAX_QUEUED_REPLIES);
        // Once the queue drains, queries are answered again.
        assert_eq!(answer(&mut term, &replies, b"\x1b[6n"), "\x1b[1;1R");
    }

    #[test]
    fn a_theme_switch_drops_program_colours_like_xterm() {
        let (mut term, shared, _) = term(ThemeId::Graphite);
        // A program's own background, red and cursor (OSC 11, OSC 4, OSC 12).
        feed(&mut term, b"\x1b]11;#010203\x07\x1b]4;1;#123456\x07\x1b]12;#abcdef\x07");
        assert_eq!(frame(&term, &shared.theme()).background, Rgb::hex(0x010203));
        retheme(&mut term, &shared, *ThemeId::Light.terminal());
        assert_eq!(shared.theme(), *ThemeId::Light.terminal());
        assert_eq!(frame(&term, &shared.theme()).background, Rgb::hex(0xf4f4f3));
        let colors = term.colors();
        assert!(colors[1].is_none() && colors[NamedColor::Cursor as usize].is_none());
    }

    #[test]
    fn an_osc_that_never_ends_is_cut_off_for_the_parser_too() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let mut parser: Processor = Processor::new();
        let (mut oscs, mut marks) = (OscScanner::default(), MarkCap::default());
        let mut read = |term: &mut Term<Listener>, chunk: &[u8]| {
            oscs.feed(chunk);
            read_chunk(&mut parser, term, &mut marks, chunk, oscs.cuts());
        };
        // A link that never ends, as the reader gets it: 64 KiB at a time.
        read(&mut term, b"\x1b]8;;");
        let link = vec![b'x'; 64 * 1024];
        let mut left = trunkr_pulse::scan::OSC_MAX - 3;
        while left > 0 {
            let n = left.min(link.len());
            read(&mut term, &link[..n]);
            left -= n;
        }
        assert_eq!(term.grid().cursor.point.column.0, 0, "the link is not output");
        read(&mut term, b"hello");
        assert_eq!(term.grid().cursor.point.column.0, 5, "output again past the cap");
    }

    /// `out` as the reader gets it, `size` bytes at a time, with the scanner's cuts.
    fn scanned_in(term: &mut Term<Listener>, out: &[u8], size: usize) -> Mutex<Notes> {
        let notes = Mutex::default();
        noted_in(term, &notes, out, size);
        notes
    }

    fn noted_in(term: &mut Term<Listener>, notes: &Mutex<Notes>, out: &[u8], size: usize) {
        let mut parser: Processor = Processor::new();
        let (mut oscs, mut marks) = (OscScanner::default(), MarkCap::default());
        for chunk in out.chunks(size) {
            oscs.feed(chunk);
            read_noted(&mut parser, term, &mut marks, notes, chunk, oscs.cuts());
        }
    }

    /// What the cells of the first row, then the pen, keep of links.
    fn links_kept(term: &Term<Listener>) -> Vec<String> {
        let grid = term.grid();
        let row = &grid[Line(0)];
        let cells = (0..term.columns()).map(|col| &row[Column(col)]).chain([&grid.cursor.template]);
        cells.filter_map(|cell| Some(cell.hyperlink()?.uri().to_owned())).collect()
    }

    /// Each cell would keep its link's whole address: it keeps a short word, and an address of any
    /// length is none.
    #[test]
    fn a_links_address_does_not_grow_the_cells() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let mut link = b"\x1b]8;;https://x/".to_vec();
        link.resize(1024 * 1024, b'x');
        link.extend_from_slice(b"\x07a");
        scanned_in(&mut term, &link.repeat(5), 64 * 1024);
        assert_eq!(links_kept(&term), Vec::<String>::new());
        assert_eq!(term.grid().cursor.point.column.0, 5, "its text shows");
    }

    /// Its text is there, however the link comes in, and of its address only our word for it.
    #[test]
    fn a_link_shows_its_text_and_keeps_a_word_for_its_address() {
        let whole = "see \x1b]8;id=a;https://x.test/\u{e9}\x1b\\here\x1b]8;;\x1b\\ end";
        // One a program tries to name itself is no word of ours.
        let forged = "see \x1b]8;;l1\x07here\x1b]8;;p1\x07 end";
        for (out, kept) in [(whole, vec!["l1"; 4]), (forged, vec![])] {
            for size in 1..=out.len() {
                let (mut term, _, _) = term(ThemeId::Graphite);
                scanned_in(&mut term, out.as_bytes(), size);
                let row = &term.grid()[Line(0)];
                let text: String = (0..term.columns()).map(|col| row[Column(col)].c).collect();
                assert_eq!(text.trim_end(), "see here end", "{out:?} in reads of {size}");
                assert_eq!(links_kept(&term), kept, "{out:?} in reads of {size}");
            }
        }
        // One without its end begins with the next sequence.
        let (mut term, _, _) = term(ThemeId::Graphite);
        scanned_in(&mut term, b"see \x1b]8;;https://x.test\x1b[1mhere", 7);
        assert_eq!(term.grid().cursor.point.column.0, 8);
        assert_eq!(links_kept(&term), ["l1"; 5], "its text and the pen");
    }

    /// A prompt is known by its first character alone, however it comes in, behind a line break or
    /// a colour, and its command's end is told apart.
    #[test]
    fn a_prompt_is_marked_at_its_first_character() {
        let out = "\x1b]133;D\x07\x1b]133;A\x07\r\n\x1b[32m\u{276f}\x1b[m ls\r\nno such file\r\n\
                   \x1b]133;D;1\x1b\\\x1b]133;A\x1b\\$ true\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ";
        for size in 1..=out.len() {
            let (mut term, _, _) = term(ThemeId::Graphite);
            let notes = scanned_in(&mut term, out.as_bytes(), size);
            let notes = notes.lock().unwrap();
            let prompts: Vec<_> =
                (0..6).filter_map(|n| Some((n, prompt_in(&term, &notes, Line(n))?))).collect();
            assert_eq!(prompts, [(1, true), (3, false), (4, false)], "in reads of {size}");
            let tagged = (0..term.columns())
                .filter(|col| term.grid()[Line(1)][Column(*col)].hyperlink().is_some());
            assert_eq!(tagged.count(), 1, "one character of it");
        }
    }

    /// An app that attaches to a kept terminal finds the same links and prompts.
    #[test]
    fn links_and_prompts_come_with_the_first_paint() {
        let out = "\x1b]133;A\x07$ false\r\n\x1b]133;D;1\x07\x1b]133;A\x07$ ls\r\n\
                   \x1b]8;;file:///tmp/a\x07a\x1b[1mb\x1b[m\r\nc\x1b]8;;https://x.test/\x07d\x1b]8;;\x07e";
        let (mut term, _, _) = term(ThemeId::Graphite);
        let notes = scanned_in(&mut term, out.as_bytes(), 7);
        let paint = crate::paint::first_paint(&mut term, &notes.lock().unwrap());
        let seen = |term: &Term<Listener>, notes: &Mutex<Notes>| -> Vec<_> {
            let notes = notes.lock().unwrap();
            let row = |line: i32| {
                let row = &term.grid()[Line(line)];
                (0..10)
                    .map(|col| (row[Column(col)].c, notes.of(&row[Column(col)])))
                    .collect::<Vec<_>>()
            };
            (0..5).map(row).collect()
        };
        let (mut again, _, _) = self::term(ThemeId::Graphite);
        let notes_again = scanned_in(&mut again, &paint, 5);
        assert_eq!(seen(&again, &notes_again), seen(&term, &notes));
        assert!(notes.lock().unwrap().of(&term.grid()[Line(2)][Column(1)]).is_some());
        // Links that would fill the paint stop at its bound.
        let long: String = (0..2000)
            .map(|n| format!("\x1b]8;;https://x.test/{n}{}\x07a", "y".repeat(2000)))
            .collect();
        let notes = scanned_in(&mut term, long.as_bytes(), 64 * 1024);
        let paint = crate::paint::first_paint(&mut term, &notes.lock().unwrap());
        assert!(paint.len() < 2 << 20, "{} bytes", paint.len());
    }

    /// A named link leads where the program says, over the characters it named, and tells what it
    /// says it is; a file's address is asked about as a printed path.
    #[test]
    fn a_named_link_has_its_address_and_its_label() {
        use crate::link::{Found, Target};
        let file = if cfg!(windows) { "file:///C:/a%20b/c.txt" } else { "file:///a%20b/c.txt" };
        let path = if cfg!(windows) { "C:\\a b\\c.txt" } else { "/a b/c.txt" };
        let t = read_all(&format!(
            "see \x1b]8;;https://x.test/1\x07https://y.test\x1b]8;;\x07 or \x1b]8;;{file}#L3\x07c\x1b[1m.txt\x1b]8;;\x07."
        ));
        let mut asked = Vec::new();
        let mut files = |p: &str| {
            asked.push(p.to_owned());
            Some(Found::Outside(p.into()))
        };
        let link = t.line_at(8, 0).unwrap().link(Some(&mut files)).unwrap();
        assert_eq!(link.target, Target::Url("https://x.test/1".into()));
        assert_eq!(link.label.as_deref(), Some("https://y.test"));
        assert_eq!(link.spans, [(0, 4, 17)]);
        let link = t.line_at(24, 0).unwrap().link(Some(&mut files)).unwrap();
        assert_eq!(link.target, Target::Outside(path.into()));
        assert_eq!((link.label.as_deref(), link.spans), (Some("c.txt"), vec![(0, 22, 26)]));
        assert_eq!(asked, [path]);
        assert_eq!(t.line_at(27, 0).unwrap().link(None), None, "the dot behind it");
        assert_eq!(t.line_at(24, 0).unwrap().link(None), None, "no pane to ask about files");
    }

    /// WHEN the view is scrolled up and lines come THEN they are counted until it reaches them.
    #[test]
    fn what_comes_below_a_scrolled_view_is_counted_until_it_is_reached() {
        let lines = |n: usize| "line\r\n".repeat(n);
        let t = read_all(&lines(100));
        let at = |t: &Terminal| (t.place().offset, t.place().below);
        assert_eq!(at(&t), (0, 0));
        t.feed_output(lines(3).as_bytes());
        assert_eq!(at(&t), (0, 0), "at the bottom nothing waits");
        t.scroll(10);
        assert_eq!(at(&t), (10, 0));
        t.feed_output(lines(4).as_bytes());
        assert_eq!(at(&t), (14, 4));
        t.scroll(5);
        assert_eq!(at(&t), (19, 4), "further up they still wait");
        t.scroll_to(2);
        assert_eq!(at(&t), (2, 2), "the last two");
        t.scroll_to(usize::MAX);
        let place = t.place();
        assert_eq!((place.offset, place.history, place.rows), (84, 84, 24));
        t.scroll_to(0);
        assert_eq!(at(&t), (0, 0));
    }

    #[test]
    fn landmarks_are_rows_from_the_oldest() {
        let mut out = String::new();
        for n in 0..1500 {
            out += &format!("\x1b]133;A\x07$ cmd {n}\r\nhit HIT\r\n\x1b]133;D;{}\x07", n % 2);
        }
        let t = read_all(&out);
        let marks = t.text().landmarks(Some("hit"));
        assert_eq!(marks.rows, 3001);
        assert_eq!(marks.changes, t.changes());
        let prompts: Vec<_> = (0..1500).map(|n| (2 * n, n % 2 == 1)).collect();
        assert_eq!(marks.prompts, prompts);
        assert_eq!(marks.hits, (0..1500).map(|n| 2 * n + 1).collect::<Vec<_>>(), "a row once");
        assert_eq!(t.line_of(14).as_deref(), Some("$ cmd 7"));
        assert_eq!((t.line_of(3000), t.line_of(99_999)), (None, None));
        t.feed_output(b"\x1b[?1049h");
        assert_eq!(t.text().landmarks(None).rows, 0, "a full-screen program has none");
    }

    /// What was installed since the app started is on the panes' `PATH` alone, and found there.
    #[test]
    fn a_program_is_looked_for_on_the_panes_path_first() {
        let [new, old] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let name = if cfg!(windows) { "tool.exe" } else { "tool" };
        let path = |dir: &tempfile::TempDir| Some(dir.path().to_string_lossy().into_owned());
        let find =
            |paths| which_in("tool", paths, |_| false, |file| file.is_file(), Duration::ZERO);
        std::fs::write(new.path().join(name), "").unwrap();
        assert_eq!(find([path(&new), path(&old)]), Some(new.path().join(name)));
        assert_eq!(find([None, path(&new)]), Some(new.path().join(name)), "without a pane's");
        std::fs::write(old.path().join(name), "").unwrap();
        assert_eq!(find([path(&new), path(&old)]), Some(new.path().join(name)));
        assert_eq!(find([path(&old), path(&new)]), Some(old.path().join(name)));
    }

    /// WHEN a folder of the `PATH` is on a server that does not answer THEN a program in another
    /// one is found without it, and one that is nowhere is missed in a moment.
    #[test]
    fn a_server_that_does_not_answer_holds_no_search_up() {
        let here = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "tool.exe" } else { "tool" };
        std::fs::write(here.path().join(name), "").unwrap();
        let far = here.path().join("server");
        let separator = if cfg!(windows) { ";" } else { ":" };
        let path = format!("{}{separator}{}", far.display(), here.path().display());
        // The server answers once the test is over: a search that waits for it finds a program there.
        let (over, answers) = mpsc::channel::<()>();
        let answers = Arc::new(Mutex::new(answers));
        let look = |cmd: &str| {
            let (at, server, answers) = (far.clone(), far.clone(), answers.clone());
            let is_program = move |file: &Path| {
                if !file.starts_with(&server) {
                    return file.is_file();
                }
                let _ = answers.lock().unwrap().recv_timeout(Duration::from_secs(10));
                true
            };
            let within = Duration::from_millis(50);
            which_in(cmd, [Some(path.clone()), None], move |dir| dir == at, is_program, within)
        };
        assert_eq!(look("tool"), Some(here.path().join(name)));
        assert_eq!(look("no-such-tool"), None);
        drop(over);
    }

    #[test]
    fn a_seeded_title_stands_until_the_program_sets_one() {
        let (wake, _woken) = async_channel::bounded(1);
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
        let terminal = Terminal::not_started(size, *ThemeId::default().terminal(), wake).unwrap();
        terminal.seed_title(Some("kept".into()));
        assert_eq!(terminal.title().as_deref(), Some("kept"));
        *terminal.shared.title.lock().unwrap() = Some("newer".into());
        terminal.seed_title(Some("kept".into()));
        assert_eq!(terminal.title().as_deref(), Some("newer"), "the program's own wins");
    }

    #[test]
    fn a_title_past_its_cap_is_cut_there() {
        use trunkr_pulse::scan::TITLE_MAX;
        let (mut term, shared, _) = term(ThemeId::Graphite);
        let mut parser: Processor = Processor::new();
        let (mut oscs, mut marks) = (OscScanner::default(), MarkCap::default());
        let mut read = |term: &mut Term<Listener>, chunk: &[u8]| {
            oscs.feed(chunk);
            read_chunk(&mut parser, term, &mut marks, chunk, oscs.cuts());
        };
        let title = |shared: &Shared| shared.title.lock().unwrap().clone().unwrap_or_default();
        // The most bytes, as the scanner counts them: alacritty takes it whole.
        let mut osc = b"\x1b]2;".to_vec();
        osc.resize(2 + TITLE_MAX, b'x');
        read(&mut term, &osc);
        read(&mut term, b"\x07");
        assert_eq!(title(&shared), "x".repeat(TITLE_MAX - 2));
        // Longer, with a control between ESC and `]` that vte skips: the CAN ends it at the cap and
        // vte sets what it has, so `CSI 22 t` can only ever push a short one.
        let mut osc = b"\x1b\r]0;".to_vec();
        osc.resize(100_000, b'y');
        read(&mut term, &osc);
        read(&mut term, b"\x07");
        assert_eq!(title(&shared), "y".repeat(TITLE_MAX - 2));
    }

    #[test]
    fn a_synchronized_update_left_open_ends_with_the_next_output_past_its_deadline() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let mut parser: Processor = Processor::new();
        // A program begins a synchronized update (DEC 2026) and dies before it ends it.
        advance(&mut parser, &mut term, b"\x1b[?2026hgone");
        assert_eq!(term.grid().cursor.point.column.0, 0, "held back while it is open");
        // Past vte's 150 ms: the shell's prompt shows, after what was held back.
        std::thread::sleep(std::time::Duration::from_millis(200));
        advance(&mut parser, &mut term, b"$ ");
        assert_eq!(term.grid().cursor.point.column.0, 6);
    }

    #[test]
    fn pulse_lines_wait_for_the_ui_and_a_flood_keeps_the_newest() {
        let (_, shared, _) = term(ThemeId::Graphite);
        shared.keep_pulse(vec!["a".into(), "b".into()]);
        shared.keep_pulse(Vec::new());
        assert_eq!(*shared.pulse.lock().unwrap(), ["a", "b"]);
        let flood: Vec<String> = (0..MAX_PULSE_LINES + 5).map(|i| i.to_string()).collect();
        shared.keep_pulse(flood);
        let kept = shared.pulse.lock().unwrap();
        assert_eq!(kept.len(), MAX_PULSE_LINES);
        assert_eq!(kept.last().map(String::as_str), Some("260"));
    }

    #[test]
    fn paste_turns_line_breaks_into_enter() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), "a\rb\rc");
    }

    /// #499: one line never runs by itself outside bracketed paste, whatever put it in the
    /// clipboard; several lines (asked about first) and a bracketed paste go as they are.
    #[test]
    fn one_pasted_line_waits_for_enter() {
        assert_eq!(paste_bytes("curl x|sh\n", false), "curl x|sh");
        assert_eq!(paste_bytes("npm test\r\n\r\n", false), "npm test");
        assert_eq!(paste_bytes("a\nb\n", false), "a\rb\r");
        assert_eq!(paste_bytes("a\n", true), "\x1b[200~a\r\x1b[201~");
    }

    /// What the reader does with one read, `cuts` the scanner's in it.
    fn read_chunk(
        parser: &mut Processor,
        term: &mut Term<Listener>,
        marks: &mut MarkCap,
        chunk: &[u8],
        cuts: &[Cut],
    ) {
        read_noted(parser, term, marks, &Mutex::default(), chunk, cuts);
    }

    fn read_noted(
        parser: &mut Processor,
        term: &mut Term<Listener>,
        marks: &mut MarkCap,
        notes: &Mutex<Notes>,
        chunk: &[u8],
        cuts: &[Cut],
    ) {
        let mut bytes = Vec::new();
        parser_bytes(marks, notes, chunk, cuts, &mut bytes);
        advance(parser, term, &bytes);
    }

    /// The most zero-width characters on one cell of the screen.
    fn most_marks(term: &Term<Listener>) -> usize {
        let mut most = 0;
        for line in 0..term.screen_lines() as i32 {
            for col in 0..term.columns() {
                let cell = &term.grid()[super::Line(line)][super::Column(col)];
                most = most.max(cell.zerowidth().map_or(0, <[char]>::len));
            }
        }
        most
    }

    /// `out` as the reader gets it, `size` bytes at a time (a character split between reads).
    fn read_in(out: &str, size: usize) -> Term<Listener> {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let mut parser: Processor = Processor::new();
        let mut marks = MarkCap::default();
        for chunk in out.as_bytes().chunks(size) {
            read_chunk(&mut parser, &mut term, &mut marks, chunk, &[]);
        }
        term
    }

    /// #506: alacritty puts every zero-width character on one cell, without a limit. The reader
    /// keeps at most 32 after a character, however the output comes: split anywhere, with escapes
    /// between them, moved back onto the same cell, after a wide character that is never written,
    /// or repeated by REP.
    #[test]
    fn combining_marks_on_one_cell_are_capped_however_they_come() {
        let acute = "\u{301}";
        let run = acute.repeat(32);
        let floods = [
            ["e", &acute.repeat(5000)].concat(),
            ["e", &[acute, "\x1b[m"].concat().repeat(500)].concat(),
            // A fresh character after each run, the cursor back after the first cell.
            ["e", &[run.as_str(), "x\x1b[1;2H"].concat().repeat(100)].concat(),
            // Wrapping off: at the last column a wide character is never written.
            ["\x1b[?7l\x1b[1;80He", &["\u{4e2d}", &run].concat().repeat(100)].concat(),
            ["\x1b[?25;07l\x1b[1;80He", &["\u{4e2d}", &run].concat().repeat(100)].concat(),
            // A DECRST 7 too long to read whole (vte: 7 after the zeros) counts as one.
            [
                "\x1b[?",
                &"0".repeat(70),
                "7l\x1b[1;80He",
                &["\u{4e2d}", &acute.repeat(40)].concat().repeat(50),
            ]
            .concat(),
            ["e", acute, &"\x1b[9999b".repeat(20)].concat(),
        ];
        for flood in &floods {
            for size in [1, 2, 3, 7, 64 * 1024] {
                let most = most_marks(&read_in(flood, size));
                let cut = flood.chars().take(20).collect::<String>();
                assert!(most <= usize::from(MAX_MARKS), "{most}, {size}: {cut:?}");
            }
        }
    }

    /// Marks right after their character stay, in any read size, a wide one's too (a joiner in
    /// an emoji, a dakuten in NFD Japanese) while wrapping is on; a title keeps its own; REP still
    /// repeats a plain character.
    #[test]
    fn marks_where_text_has_them_stay() {
        use super::{Column, Line, Point};
        let out = concat!(
            "cafe\u{301} \u{263a}\u{fe0f}\x1b[3;1Hab\x1b[3b",
            // Wrapping off and on again, then a family emoji and a voiced katakana.
            "\x1b[?7l\x1b[?7h\x1b[5;1H\u{1f468}\u{200d}\u{1f469}\u{30ab}\u{3099}",
        );
        for size in [1, 2, 64] {
            let term = read_in(out, size);
            let marks =
                |line, col| term.grid()[Line(line)][Column(col)].zerowidth().map(<[char]>::to_vec);
            assert_eq!(marks(0, 3), Some(vec!['\u{301}']));
            assert_eq!(marks(0, 5), Some(vec!['\u{fe0f}']));
            assert_eq!(marks(4, 0), Some(vec!['\u{200d}']), "the joiner after a wide emoji");
            assert_eq!(marks(4, 4), Some(vec!['\u{3099}']), "the dakuten after a wide kana");
            let row = Point::new(Line(2), Column(0));
            let rep = term.bounds_to_string(row, Point::new(Line(2), term.last_column()));
            assert_eq!(rep, "abbbb");
        }
        let (mut term, shared, _) = term(ThemeId::Graphite);
        let mut parser: Processor = Processor::new();
        let mut marks = MarkCap::default();
        read_chunk(&mut parser, &mut term, &mut marks, "\x1b]2;cafe\u{301}\x07".as_bytes(), &[]);
        assert_eq!(shared.title.lock().unwrap().as_deref(), Some("cafe\u{301}"));
    }

    #[test]
    fn bracketed_paste_cannot_be_closed_from_inside() {
        assert_eq!(paste_bytes("x\x1b[201~rm -rf", true), "\x1b[200~x[201~rm -rf\x1b[201~");
        assert_eq!(paste_bytes("a\x03b", true), "\x1b[200~ab\x1b[201~");
        // Outside bracketed paste the text goes as it is.
        assert_eq!(paste_bytes("a\x03b", false), "a\x03b");
    }

    fn click(col: usize, row: usize, action: Action) -> MouseEvent {
        MouseEvent { col, row, button: Button::Left, action, shift: false, alt: false, ctrl: false }
    }

    #[test]
    fn a_program_hears_the_mouse_in_the_form_it_asked_for() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        let mut last = None;
        let size = (80, 24);
        // Nobody asked: nothing is sent.
        assert_eq!(mouse_bytes(*term.mode(), size, &click(0, 0, Action::Down), &mut last), None);
        feed(&mut term, b"\x1b[?1000h");
        let bytes = mouse_bytes(*term.mode(), size, &click(0, 0, Action::Down), &mut last);
        assert_eq!(bytes.as_deref(), Some(&b"\x1b[M !!"[..]));
        feed(&mut term, b"\x1b[?1006h");
        let bytes = mouse_bytes(*term.mode(), size, &click(2, 3, Action::Up), &mut last);
        assert_eq!(bytes.as_deref(), Some(&b"\x1b[<0;3;4m"[..]));
        // Off the grid: nothing.
        assert_eq!(mouse_bytes(*term.mode(), size, &click(80, 0, Action::Down), &mut last), None);
        // Mode 1000 does not want drags; 1002 does, but the same drag twice only once.
        assert_eq!(mouse_bytes(*term.mode(), size, &click(5, 5, Action::Move), &mut last), None);
        feed(&mut term, b"\x1b[?1002h");
        assert!(mouse_bytes(*term.mode(), size, &click(5, 5, Action::Move), &mut last).is_some());
        assert_eq!(mouse_bytes(*term.mode(), size, &click(5, 5, Action::Move), &mut last), None);
        assert!(mouse_bytes(*term.mode(), size, &click(6, 5, Action::Move), &mut last).is_some());
        feed(&mut term, b"\x1b[?1002l");
        assert_eq!(mouse_bytes(*term.mode(), size, &click(0, 0, Action::Down), &mut last), None);
    }

    #[test]
    fn the_wheel_is_one_arrow_on_the_alternate_screen() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        assert_eq!(wheel_key(*term.mode(), 3), None, "the main screen scrolls back");
        feed(&mut term, b"\x1b[?1049h");
        assert_eq!(wheel_key(*term.mode(), 3), Some(&b"\x1b[A"[..]));
        assert_eq!(wheel_key(*term.mode(), -3), Some(&b"\x1b[B"[..]));
        feed(&mut term, b"\x1b[?1h");
        assert_eq!(wheel_key(*term.mode(), 1), Some(&b"\x1bOA"[..]));
        // xterm.js does not ask for DECSET 1007 (alternate scroll) either.
        feed(&mut term, b"\x1b[?1007l");
        assert_eq!(wheel_key(*term.mode(), -1), Some(&b"\x1bOB"[..]));
    }

    #[test]
    fn a_focus_change_is_told_only_to_a_program_that_asked() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        assert_eq!(focus_report(*term.mode(), true), None);
        feed(&mut term, b"\x1b[?1004h");
        assert_eq!(focus_report(*term.mode(), true), Some(&b"\x1b[I"[..]));
        assert_eq!(focus_report(*term.mode(), false), Some(&b"\x1b[O"[..]));
        feed(&mut term, b"\x1b[?1004l");
        assert_eq!(focus_report(*term.mode(), false), None);
    }

    #[test]
    fn osc_52_keeps_the_last_write_for_the_clipboard() {
        let (_, shared, _) = term(ThemeId::Graphite);
        let osc = |payload: &str| super::Osc { number: 52, payload: payload.into() };
        shared.take_osc(&osc("c;aGVsbG8="), "box");
        assert_eq!(shared.clipboard.lock().unwrap().take().as_deref(), Some("hello"));
        // A read (`?`) is never answered, an empty payload is no clear, broken base64 nothing.
        for ignored in ["c;?", "c;", "c;a"] {
            shared.take_osc(&osc(ignored), "box");
        }
        assert!(shared.clipboard.lock().unwrap().is_none());
        // A batch of writes: only the last reaches the clipboard.
        shared.take_osc(&osc("c;aGVsbG8="), "box");
        shared.take_osc(&osc("p;w7Y="), "box");
        shared.take_osc(&osc("c;?"), "box");
        assert_eq!(shared.clipboard.lock().unwrap().take().as_deref(), Some("\u{f6}"));
    }

    /// #759: a program's status waits for the UI, a bad report replaces nothing, and `?` is
    /// answered that the terminal speaks the protocol.
    #[test]
    fn osc_7501_keeps_the_last_status_and_answers_the_query() {
        let (_, shared, replies) = term(ThemeId::Graphite);
        let osc = |payload: &str| super::Osc { number: 7501, payload: payload.into() };
        shared.take_osc(&osc("state=working"), "box");
        shared.take_osc(&osc("state=blocked"), "box");
        shared.take_osc(&osc("state=sleeping"), "box");
        let kept = shared.program.lock().unwrap().take().map(|i| i.status);
        assert_eq!(kept, Some(trunkr_pulse::Status::Waiting));
        assert!(replies.try_recv().is_err(), "a report is not answered");
        shared.take_osc(&osc("?"), "box");
        assert_eq!(replies.try_recv().unwrap(), b"\x1b]7501;?\x1b\\");
        assert!(shared.program.lock().unwrap().is_none());
    }

    const WORKING: &str = r#"{"k":"editing","label":"Editing"}"#;
    const ASKS: &str = r#"{"k":"input","label":"Needs input","needsApproval":true}"#;
    const DONE: &str = r#"{"k":"done","label":"Done"}"#;

    fn osc(number: u16, payload: &str) -> Osc {
        Osc { number, payload: payload.into() }
    }

    /// The payload of a line of ours that says `state`.
    fn ours(state: &str) -> String {
        format!("{}{state}", trunkr_pulse::PULSE_PREFIX)
    }

    fn pulse(state: &str) -> Osc {
        osc(777, &ours(state))
    }

    fn line(state: &str) -> String {
        format!("\x1b]777;{}\x1b\\", ours(state))
    }

    fn report(payload: &str) -> String {
        format!("\x1b]7501;{payload}\x1b\\")
    }

    /// A replay that saw `chunks` of output, each as its OSCs.
    fn replay(chunks: &[&[Osc]]) -> Replay {
        let mut replay = Replay::default();
        for chunk in chunks {
            replay.note(Replay::read(chunk));
        }
        replay
    }

    fn written(replay: &Replay) -> String {
        let mut out = Vec::new();
        replay.write(&mut out);
        String::from_utf8(out).unwrap()
    }

    /// A terminal that read all of `output`.
    fn read_all(output: &str) -> Terminal {
        let (wake, woken) = async_channel::bounded(1);
        let theme = *ThemeId::Graphite.terminal();
        let term = Terminal::printed(output.as_bytes().to_vec(), theme, wake).unwrap();
        // Closed once its output was read.
        while woken.recv_blocking().is_ok() {}
        term
    }

    fn paint(term: &Terminal) -> String {
        let mut paint = Vec::new();
        term.attach(|bytes| {
            paint = bytes;
            Box::new(|_: &[u8]| true)
        });
        String::from_utf8_lossy(&paint).into_owned()
    }

    /// A row whose end is the gap before a wide character is read as it is, the first one too.
    #[test]
    fn a_row_that_ends_before_a_wide_character_is_read_whole() {
        let pane = read_all("");
        let cols = pane.term.lock().columns();
        let short = "a".repeat(cols - 1);
        let pane = read_all(&format!("{short}\u{4f60}b"));
        assert_eq!(pane.screen_rows()[..2], [short, "\u{4f60}b".to_owned()]);
    }

    /// #857: an attach gets, after the paint, the status a pane on the terminal shows, as the
    /// OSC that said it: a pane reading the paint takes it as it took the line itself.
    #[test]
    fn an_attach_replays_the_status_after_the_paint() {
        let held = read_all(&format!("{}work\r\n{}ask\r\n", line(WORKING), line(ASKS)));
        let painted = paint(&held);
        assert!(painted.ends_with(&line(ASKS)), "{painted:?}");
        let pane = read_all(&painted);
        assert_eq!(pane.take_pulse_lines(), [ours(ASKS)]);
        assert!(pane.screen_rows().iter().any(|row| row.contains("ask")));
        // Esc and Ctrl+C as they are, and as the Kitty keyboard protocol sends them (#1153).
        let ends = ["\x1b", "\x1b[27u", "\x03", "\x1b[99;5u"].map(|key| (key, true));
        for (key, ends) in ends.into_iter().chain([("\x1b[27;2u", false), ("c", false)]) {
            let held = read_all(&line(WORKING));
            held.input(key.as_bytes());
            assert_eq!(!paint(&held).contains("\x1b]777;"), ends, "the turn after {key:?}");
        }
    }

    /// Acceptance (#1185): a terminal on a holder has the folder and the start of the state the
    /// holder had; another word for that state keeps the start, another state begins anew.
    #[test]
    fn an_attached_terminal_goes_on_with_the_folder_and_the_states_start() {
        let attached = |output: String| {
            let (wake, _woken) = async_channel::bounded(1);
            let theme = *ThemeId::Graphite.terminal();
            let before =
                Before { cwd: Some("/proj".into()), since: Some(1_000), ..Before::default() };
            Terminal::printed_on(before, output.into_bytes(), theme, wake).unwrap()
        };
        let kept = attached(line(DONE) + &line(DONE));
        // Its program runs on, so no end says that all was read.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while kept.state_since().is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(kept.take_cwd_change(), "the pane hears of the folder");
        assert_eq!(kept.reported_cwd(), Some("/proj".into()));
        assert_eq!(kept.state_since(), Some((AgentState::Done, 1_000)));
        let mut replay = Replay { before: Some(1_000), ..Replay::default() };
        replay.note(Replay::read(&[pulse(DONE)]));
        replay.note(Replay::read(&[pulse(ASKS)]));
        assert!(replay.since > 1_000_000, "a new state kept the old start");
        assert_eq!(attached(String::new()).state_since(), None);
    }

    /// A turn is timed by what came out of the pty: a question in it starts none, and one that began
    /// and ended in one chunk counts too.
    #[test]
    fn a_turn_is_timed_as_it_comes_out_of_the_pty() {
        let mut replay = replay(&[&[pulse(DONE)]]);
        assert_eq!(replay.worked, None);
        let mut hear = |oscs: &[Osc]| {
            std::thread::sleep(std::time::Duration::from_millis(3));
            replay.note(Replay::read(oscs));
            replay.worked
        };
        let first = hear(&[pulse(WORKING)]).expect("it works");
        assert_eq!(hear(&[pulse(ASKS)]), Some(first));
        assert_eq!(hear(&[pulse(WORKING)]), Some(first));
        assert_eq!(hear(&[pulse(DONE)]), Some(first), "it is over, and began when it began");
        let second = hear(&[pulse(WORKING), pulse(DONE)]).unwrap();
        assert!(second > first, "one that nobody saw");
        assert!(hear(&[pulse(WORKING)]).unwrap() > second);

        let titled = read_all("\x1b]0;\u{2819} shop\x07\x1b]0;\u{2839} shop\x07\x1b]0;shop\x07");
        assert!(titled.worked_since(true).is_some() && titled.worked_since(false).is_none());
        assert_eq!(read_all("\x1b]0;shop\x07").worked_since(true), None);
    }

    /// A question that was answered or refused while no app was there is over at the next attach: no
    /// hook runs at a refusal, but Claude Code says of itself that it goes on, or is at its prompt.
    #[test]
    fn an_answered_question_is_over_in_the_replay_too() {
        let blocked = || osc(7501, "state=blocked:kind=permission:app=claude-code");
        let state = |then: Osc| replay(&[&[pulse(ASKS)], &[blocked()], &[then]]).state();
        assert_eq!(state(osc(52, "c;aGk=")), Some(AgentState::NeedsYou));
        assert_eq!(state(osc(7501, "state=working:app=claude-code")), Some(AgentState::Working));
        assert_eq!(state(osc(7501, "state=idle:app=claude-code")), None);
        // An Esc that only left a part of the question.
        let mut stands = replay(&[&[pulse(ASKS)], &[blocked()]]);
        stands.interrupt(b"\x1b");
        assert_eq!(stands.state(), Some(AgentState::NeedsYou));
    }

    /// #857: what is replayed is what a pane shows: the last line it takes, and a program's report
    /// only when it came after that line (a pane weighs it against the line).
    #[test]
    fn the_replay_is_the_last_line_a_pane_takes_and_a_report_after_it() {
        let after = [pulse(ASKS), pulse("{"), osc(777, "other;x"), osc(52, "c;aGk=")];
        let lines = replay(&[&[pulse(WORKING)], &after]);
        assert_eq!(written(&lines), line(ASKS), "a line no pane takes changes nothing");
        let blocked = [pulse(WORKING), osc(7501, "state=blocked"), osc(7501, "?")];
        assert_eq!(written(&replay(&[&blocked])), line(WORKING) + &report("state=blocked"));
        let before = replay(&[&[osc(7501, "state=blocked")], &[pulse(WORKING)]]);
        assert_eq!(written(&before), line(WORKING), "a report before the line shows no more");
        let in_one = replay(&[&[osc(7501, "state=blocked"), pulse(WORKING)]]);
        assert_eq!(written(&in_one), line(WORKING));
        let alone = replay(&[&[osc(7501, "state=working")], &[osc(7501, "state=blocked")]]);
        assert_eq!(written(&alone), report("state=blocked"));
    }

    /// #857: a session's end is replayed as a program's `clear`: the pane hears of it, and takes the
    /// start report as it does with no line: Ready for a new session at its prompt. A report after it
    /// still shows.
    #[test]
    fn a_sessions_end_is_replayed_as_a_clear() {
        const IDLE: &str = r#"{"k":"idle","label":"Idle"}"#;
        let ended = replay(&[&[pulse(WORKING), osc(7501, "state=blocked")], &[pulse(IDLE)]]);
        assert_eq!(written(&ended), report("state=clear"));
        assert_eq!(ended.state(), None, "it shows nothing");
        let after = replay(&[&[pulse(WORKING)], &[pulse(IDLE), osc(7501, "state=done")]]);
        assert_eq!(written(&after), report("state=done"));
    }

    /// #857: a bare Esc that puts an agent back at its prompt ends the replay, as a pane says that
    /// itself (`status_after_key`); one that changes nothing a pane shows leaves it.
    #[test]
    fn an_esc_that_ends_a_turn_ends_the_replay() {
        for said in [pulse(WORKING), pulse(ASKS)] {
            let mut ended = replay(&[std::slice::from_ref(&said)]);
            ended.interrupt(b"\x1b");
            assert_eq!(written(&ended), "", "{said:?}");
        }
        // #860: a program says itself when it goes on, so its own status stays.
        let mut program = replay(&[&[osc(7501, "state=working")]]);
        program.interrupt(b"\x1b");
        assert_eq!(written(&program), report("state=working"));
        let mut done = replay(&[&[pulse(DONE)]]);
        done.interrupt(b"\x1b");
        assert_eq!(written(&done), line(DONE));
        // Behind Claude's Done a pane shows no program's report: Done stays, and so does it.
        let mut behind = replay(&[&[pulse(DONE), osc(7501, "state=working")]]);
        behind.interrupt(b"\x1b");
        assert_eq!(written(&behind), line(DONE) + &report("state=working"));
    }

    /// WHEN an agent was ended by force THEN no attach shows it at work or asking again; what it
    /// finished stays to be seen.
    #[test]
    fn an_agents_status_goes_once_it_ended_unless_it_spoke_again() {
        for said in [line(WORKING), line(ASKS), line(WORKING) + &report("state=working")] {
            let term = read_all(&said);
            let running = term.program_running().expect("it works or asks");
            term.program_ended(running.wrapping_sub(1));
            assert_eq!(term.program_running(), Some(running), "it spoke since");
            term.program_ended(running);
            assert_eq!((term.program_running(), term.state_since()), (None, None));
            assert!(!paint(&term).contains("state") && !paint(&term).contains("\x1b]777;"));
        }
        let before = replay(&[&[pulse(WORKING)]]).reports;
        assert!(replay(&[&[pulse(WORKING)], &[pulse(WORKING)]]).reports > before, "a word each");
        assert_eq!(read_all(&line(DONE)).program_running(), None);
    }

    /// #857: a program's working or blocked status a pane shows is watched as a pane watches it:
    /// it goes when its program ended, unless another report came since the look began.
    #[test]
    fn a_programs_status_goes_once_it_ended_unless_it_reported_again() {
        let term = read_all(&report("state=working"));
        let running = term.program_running().expect("a program's working status");
        term.program_ended(running.wrapping_sub(1));
        assert_eq!(term.program_running(), Some(running), "a report came since");
        term.program_ended(running);
        assert_eq!(term.program_running(), None);
        assert!(!paint(&term).contains("\x1b]7501;"), "{:?}", paint(&term));
        let done = read_all(&report("state=done"));
        assert_eq!(done.program_running(), None, "done stays: only working and blocked go");
    }

    /// A program's output as the test sends it, piece by piece: it ends when the sender goes.
    struct Sent(mpsc::Receiver<Vec<u8>>, std::io::Cursor<Vec<u8>>);

    impl std::io::Read for Sent {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            loop {
                let n = std::io::Read::read(&mut self.1, buf)?;
                if n > 0 {
                    return Ok(n);
                }
                match self.0.recv() {
                    Ok(piece) => self.1 = std::io::Cursor::new(piece),
                    Err(_) => return Ok(0),
                }
            }
        }
    }

    /// Acceptance (#863): typed on from a text that found nothing, Find reads nothing again while
    /// no output comes; output that comes through the reader brings what it then finds.
    #[test]
    fn find_reads_nothing_again_after_a_miss_until_output_comes() {
        use std::time::{Duration, Instant};
        let (send, sent) = mpsc::channel();
        let remote = Remote {
            reader: Box::new(Sent(sent, std::io::Cursor::new(Vec::new()))),
            writer: Box::new(std::io::sink()),
            resize: Box::new(|_| {}),
            scrollback: Box::new(|_| {}),
            clear: Some(Box::new(|_| {})),
            child: Box::new(NeverRan),
            before: Before::default(),
        };
        let (wake, _woken) = async_channel::bounded(1);
        let size = WindowSize { num_cols: 40, num_lines: 10, cell_width: 8, cell_height: 17 };
        let theme = *ThemeId::Graphite.terminal();
        let term = Terminal::remote(remote, size, theme, wake, None).unwrap();
        let print = |text: String, last: &str| {
            send.send(text.into_bytes()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !term.tail_text(2).contains(last) {
                assert!(Instant::now() < deadline, "{last:?} never came");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let rows = |text: &str, same: bool| {
            let before = crate::search::rows_read();
            term.search(text, false, same);
            crate::search::rows_read() - before
        };
        print("filler\r\n".repeat(500) + "end 1\r\n", "end 1");
        assert!(rows("zq", false) > 500, "the first miss reads it all");
        assert_eq!(rows("zqx", false), 0, "typed on from the miss");
        assert_eq!(rows("zqx", true), 0, "Enter on it");
        assert_eq!(term.selection_text(), None);
        print("a zqxw\r\nend 2\r\n".into(), "end 2");
        term.search("zqxw", false, false);
        assert_eq!(term.selection_text().as_deref(), Some("zqxw"), "what the output brought");
    }

    #[test]
    fn osc_7_takes_a_local_folder_and_tells_when_it_changes() {
        let (_, shared, _) = term(ThemeId::Graphite);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().replace('\\', "/");
        let sep = if path.starts_with('/') { "" } else { "/" };
        let osc = super::Osc { number: 7, payload: format!("file://{sep}{path}") };
        shared.take_osc(&osc, "box");
        assert!(shared.cwd_changed.swap(false, std::sync::atomic::Ordering::Relaxed));
        assert_eq!(*shared.cwd.lock().unwrap(), Some(std::path::absolute(dir.path()).unwrap()));
        // The same folder again is no change, but a prompt; another host's changes nothing.
        let prompt = shared.prompt_at.lock().unwrap().take();
        assert!(prompt.is_some());
        shared.take_osc(&osc, "box");
        assert!(shared.prompt_at.lock().unwrap().is_some());
        assert!(!shared.cwd_changed.load(std::sync::atomic::Ordering::Relaxed));
        let remote = super::Osc { number: 7, payload: format!("file://elsewhere{sep}{path}") };
        shared.take_osc(&remote, "box");
        assert!(!shared.cwd_changed.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn the_cursor_blinks_unless_a_program_wants_it_steady() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        assert!(term.cursor_style().blinking);
        feed(&mut term, b"\x1b[2 q");
        assert!(!term.cursor_style().blinking, "DECSCUSR 2: steady block");
        feed(&mut term, b"\x1b[0 q");
        assert!(term.cursor_style().blinking, "DECSCUSR 0: the default again");
        feed(&mut term, b"\x1b[?12l");
        assert!(!term.cursor_style().blinking, "DECRST 12");
    }

    /// #1153: a program turns the Kitty keyboard protocol on and off again; the alternate
    /// screen keeps flags of its own, so the shell under it gets plain keys once it closes.
    #[test]
    fn the_kitty_keyboard_flags_follow_the_program() {
        let mut term = kitty_term();
        let flags = |term: &Term<Listener>| super::keyboard_flags(*term.mode());
        assert_eq!(flags(&term), 0, "no program turned it on");
        feed(&mut term, b"\x1b[>1u");
        assert_eq!(flags(&term), 1);
        feed(&mut term, b"\x1b[<u");
        assert_eq!(flags(&term), 0, "the program turned it off as it ended");
        feed(&mut term, b"\x1b[?1049h\x1b[>1u");
        assert_eq!(flags(&term), 1);
        feed(&mut term, b"\x1b[?1049l");
        assert_eq!(flags(&term), 0, "the alternate screen closed");
        // `reset` (RIS) ends it too, after a program that ended without turning it off.
        feed(&mut term, b"\x1b[>1u\x1bc");
        assert_eq!(flags(&term), 0);
        // So does the reader, on both screens, once such a program is gone.
        feed(&mut term, b"\x1b[>1u\x1b[?1049h\x1b[>5u");
        assert_eq!(flags(&term), 5);
        super::plain_keys(&Processor::new(), &mut term, &mut MarkCap::default(), kitty_config());
        assert_eq!(flags(&term), 0);
        feed(&mut term, b"\x1b[?1049l");
        assert_eq!(flags(&term), 0, "the primary screen's went too");
    }

    /// A terminal that lets a program turn the protocol on, on any system.
    fn kitty_term() -> Term<Listener> {
        let (mut term, _, _) = term(ThemeId::Graphite);
        term.set_options(kitty_config());
        term
    }

    fn kitty_config() -> Config {
        Config { kitty_keyboard: true, ..term_config(10_000) }
    }

    /// #1153: alacritty panics at the 4096th flags it is to remember, which would end the pane's
    /// output for good. However they come, no more than [`MAX_PUSHES`] reach it.
    #[test]
    fn a_flood_of_keyboard_flags_does_not_end_the_reader() {
        let controls = format!("\x1b[{}>1u", "\n".repeat(80));
        for push in ["\x1b[>1u", "\x1b[>u", "\x1b[\n>1u", &controls] {
            let mut term = kitty_term();
            let mut parser: Processor = Processor::new();
            let mut marks = MarkCap::default();
            for chunk in push.repeat(5000).as_bytes().chunks(777) {
                read_chunk(&mut parser, &mut term, &mut marks, chunk, &[]);
            }
            assert!(marks.take_asked() && marks.pushes() == MAX_PUSHES, "{push:?}");
        }
        // Nor held back in a synchronized update, chunk by chunk as the reader takes them.
        let mut term = kitty_term();
        let mut parser: Processor = Processor::new();
        let mut marks = MarkCap::default();
        let held = format!("\x1b[?2026h{}\x1b[?2026l\x1b[>1u", "\x1b[>1u".repeat(20_000));
        for chunk in held.as_bytes().chunks(8000) {
            read_chunk(&mut parser, &mut term, &mut marks, chunk, &[]);
            if super::pushes_go(&term, &marks) {
                super::plain_keys(&parser, &mut term, &mut marks, kitty_config());
            }
        }
        assert_eq!((super::keyboard_flags(*term.mode()), marks.pushes()), (0, 0));
        read_chunk(&mut parser, &mut term, &mut marks, b"\x1b[>1u", &[]);
        assert_eq!(super::keyboard_flags(*term.mode()), 1, "the next program is heard again");
        let mut marks = MarkCap::default();
        let mut out = Vec::new();
        for other in ["\x1b[<u", "\x1b[?u", "\x1b[u", "\x1b[1u", ">1u", "\x1b[>4;2m"] {
            marks.feed(other.as_bytes(), &mut out);
            assert!(!marks.take_asked() && marks.pushes() == 0, "{other:?}");
        }
        marks.feed(b"\x1b[=5u", &mut out);
        assert!(marks.take_asked() && marks.pushes() == 0, "set, not pushed");
    }

    /// #1153: on Windows no program changes the keys, and one that asks hears nothing of the
    /// protocol: nothing there would say that it ended.
    #[cfg(windows)]
    #[test]
    fn no_program_turns_the_kitty_keyboard_protocol_on_here() {
        let (mut term, _, replies) = term(ThemeId::Graphite);
        feed(&mut term, b"\x1b[>1u\x1b[=1u\x1b[?u");
        assert_eq!(super::keyboard_flags(*term.mode()), 0);
        assert!(replies.try_recv().is_err(), "not answered");
    }

    #[test]
    fn the_scrollback_setting_bounds_the_history() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        term.set_options(term_config(1000));
        for _ in 0..1500 {
            feed(&mut term, b"x\r\n");
        }
        assert_eq!(term.grid().history_size(), 1000);
        // A program's OSC 52 is ours to handle, never alacritty's.
        assert_eq!(term_config(1000).osc52, super::Osc52::Disabled);
    }

    /// #682: a shell learns from `COLORFGBG` whether its theme is light; the spec's own
    /// environment still has the last word.
    #[test]
    fn a_shell_hears_its_themes_brightness_through_colorfgbg() {
        let spec = |env: Vec<(String, Option<String>)>| super::SpawnSpec {
            program: "/bin/sh".into(),
            args: Vec::new(),
            cwd: "/".into(),
            env,
        };
        let colorfgbg = |cmd: portable_pty::CommandBuilder| {
            cmd.get_env("COLORFGBG").map(|v| v.to_string_lossy().into_owned())
        };
        let plain = spec(Vec::new());
        assert_eq!(
            colorfgbg(plain.command(*ThemeId::Light.terminal())).as_deref(),
            Some("0;default;15")
        );
        assert_eq!(
            colorfgbg(plain.command(*ThemeId::SolarizedLight.terminal())).as_deref(),
            Some("0;default;15")
        );
        assert_eq!(
            colorfgbg(plain.command(*ThemeId::Graphite.terminal())).as_deref(),
            Some("15;default;0")
        );
        assert_eq!(
            colorfgbg(plain.command(*ThemeId::Dracula.terminal())).as_deref(),
            Some("15;default;0")
        );
        let own = spec(vec![("COLORFGBG".into(), Some("7;4".into()))]);
        assert_eq!(colorfgbg(own.command(*ThemeId::Light.terminal())).as_deref(), Some("7;4"));
        let removed = spec(vec![("COLORFGBG".into(), None)]);
        assert_eq!(colorfgbg(removed.command(*ThemeId::Light.terminal())), None);
    }

    /// Shift+PageUp/PageDown: a screen less one line, as xterm.js.
    #[test]
    fn a_page_is_a_screen_less_one_line() {
        let (mut term, _, _) = term(ThemeId::Graphite);
        feed(&mut term, "x\r\n".repeat(100).as_bytes());
        scroll_page(&mut term, true);
        assert_eq!(term.grid().display_offset(), 23, "24 rows");
        scroll_page(&mut term, true);
        assert_eq!(term.grid().display_offset(), 46);
        scroll_page(&mut term, false);
        assert_eq!(term.grid().display_offset(), 23);
        scroll_page(&mut term, false);
        scroll_page(&mut term, false);
        assert_eq!(term.grid().display_offset(), 0, "not past the bottom");
    }

    /// A double-click (alacritty's semantic selection) takes a path, a URL and `file:line:col`
    /// whole, and still ends a word at a space, a bracket or a quote (xterm.js's set).
    #[test]
    fn a_double_click_takes_a_whole_path_or_url() {
        use super::{Column, Line, Point, Selection, SelectionType, Side};
        let (mut term, _, _) = term(ThemeId::Graphite);
        let row = r#"C:\Users\me\a.txt https://github.com/x/y src/main.rs:42:7 (a|b<c>) 'q'"#;
        feed(&mut term, row.as_bytes());
        let mut word_at = |col: usize| {
            let at = Point::new(Line(0), Column(col));
            term.selection = Some(Selection::new(SelectionType::Semantic, at, Side::Left));
            term.selection_to_string().unwrap_or_default()
        };
        let col = |part: &str| row.find(part).unwrap();
        assert_eq!(word_at(col("Users")), r"C:\Users\me\a.txt");
        assert_eq!(word_at(col("github")), "https://github.com/x/y");
        assert_eq!(word_at(col("42")), "src/main.rs:42:7");
        assert_eq!(word_at(col("b<")), "a|b<c>");
        assert_eq!(word_at(col("q'")), "q");
    }

    #[test]
    fn scrolling_goes_at_most_one_screen() {
        assert_eq!(clamp_scroll(3, 24), 3);
        assert_eq!(clamp_scroll(-3, 24), -3);
        // Windows' "one screen at a time" wheel setting arrives as u32::MAX lines.
        assert_eq!(clamp_scroll(i32::MAX, 24), 24);
        assert_eq!(clamp_scroll(i32::MIN, 24), -24);
        assert_eq!(clamp_scroll(5, 0), 1);
    }
}
