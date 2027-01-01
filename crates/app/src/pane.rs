//! One terminal pane: draws a [`Frame`] on a canvas and turns keys, clicks and the wheel into
//! terminal input. The pane renders as a cached view, so output in one pane redraws that pane only.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, DispatchPhase, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, FontFallbacks, FontStyle,
    FontWeight, Hsla, InputHandler, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, ShapedLine, SharedString, Size,
    StrikethroughStyle, Subscription, TextAlign, TextInputConfiguration, TextRun, UTF16Selection,
    UnderlineStyle, WeakEntity, Window, actions, canvas, div, fill, font, outline, point,
    prelude::*, px, rgb, size,
};
use trunkr_core::agents::{AgentDef, StateFrom, of_line};
use trunkr_core::chrome::tokens;
use trunkr_core::claude_models::{
    ConfirmMatcher, MODEL_SWITCH_CONFIRM_ANSWER, MODEL_SWITCH_CONFIRM_WINDOW_MS, composer_row,
    has_unsent, model_switch_input, model_switch_sequence, prompt_row, takes_back,
};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::command_name;
use trunkr_core::drop_path_quote::{PasteTarget, PathPasteRefusal};
use trunkr_core::osc::osc7_path_plausible;
use trunkr_core::palette::{Rgb, Theme};
use trunkr_core::paste::{has_paste_controls, needs_multiline_paste_warning};
use trunkr_core::path_links::too_long_to_start_in;
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_core::ssh_guard::logged_in;
use trunkr_core::terminal_look::CursorLook;
use trunkr_core::terminal_paths::{PATH_OPEN_DELAY_MS, path_link_hint, should_open_path_click};
use trunkr_core::theme_file::Palette;
use trunkr_core::timers::CursorBlink;
use trunkr_core::zoom::{ZoomIntent, zoom_intent};
use trunkr_core::{DRAG_SCROLL_MS, cell_at, drag_scroll_lines, grid_size, input};
use trunkr_pulse::agent_session::{LeftState, Thread};
use trunkr_pulse::asking::Asking;
use trunkr_pulse::program::{self, program_status};
use trunkr_pulse::start::{is_new_start, open_for_start, start_info};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::title::{
    CodexLeft, CodexTitles, claude_topic, may_say_topic, rule_status, spinner_title, title_status,
    unmarked,
};
use trunkr_pulse::{Agent, Key, PulseInfo, Status, parse_pulse_osc, status_after_key};
use trunkr_term::link::{Found, Link, LogicalLine, Target};
use trunkr_term::mouse::{Action, Button, MouseEvent as Report, Tracking};
use trunkr_term::{CursorShape, Frame, Style, Terminal, WindowSize};
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, FieldLook, Size as UiSize, TextField, TextFieldEvent,
    TextFieldOptions, Tip,
};

use crate::find_bar::{FindPress, Over, find_bar};
use crate::holders::{Kept, OnHolder};
use crate::launch::{Launch, NOT_HERE};
use crate::pane_start::GUESS;
use crate::paste_confirm::{Answer, confirm_multiline_paste};
use crate::timing;

mod ask_link;
mod chat;
pub(crate) mod file_paste;
pub(crate) mod glance;
mod links;
pub(crate) mod menu;
mod thumb;
pub(crate) use chat::{ChatAsks, Face, FileWay, PageWay, WebWay};
pub(crate) use file_paste::{clipboard_png, clipboard_text};
pub(crate) use glance::Glance;

actions!(terminal, [Copy, Paste, Find]);

/// The find bar over a pane: the field and the text it searched last (xterm's cached term). The
/// match it found is the terminal's selection.
struct FindBar {
    field: Entity<TextField>,
    searched: String,
    /// Which of how many matches it stands on.
    count: trunkr_term::search::Stand,
    _subscriptions: Vec<Subscription>,
}

/// Debug builds: a mouse event at a cell of the focused pane, through the same handlers as a
/// real one, to check what a program receives without a hand on the mouse:
/// `--actions 'terminal::SimulateMouse={\"kind\":\"down\",\"col\":3,\"row\":1}'`.
/// `kind`: down, up, move (button held), hover (none held), wheel-up, wheel-down; `button`:
/// left (default), middle, right.
/// Debug builds: pastes `text` as if it came from the clipboard, without touching the user's
/// clipboard: `--actions 'terminal::SimulatePaste={\"text\":\"a\\nb\\nc\"}'`.
#[cfg(debug_assertions)]
#[derive(Clone, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = terminal)]
pub struct SimulatePaste {
    pub text: String,
}

#[cfg(debug_assertions)]
#[derive(Clone, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = terminal)]
pub struct SimulateMouse {
    pub kind: String,
    pub col: usize,
    pub row: usize,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub shift: bool,
}

/// A row's height in font sizes.
const LINE_HEIGHT: f32 = 1.1;
/// The card's radius: the pane's corner is the one inside its border.
const CORNER: f32 = 10.0;
/// However much output arrives within this time, it is drawn once.
const BATCH: Duration = Duration::from_millis(4);
/// How soon a batch gpui found no window for is taken again.
const NO_WINDOW_RETRY: Duration = Duration::from_millis(50);
/// How soon after it attached a pane attaches to its holder again at the earliest (#765).
const REATTACH_GAP: Duration = Duration::from_secs(1);

/// A [`Shell::refusal`]: Windows starts nothing in the pane's folder.
const TOO_LONG: &str = "This folder's path is too long for a terminal
Windows starts no program in a folder whose path has more than 258 characters";

/// What a pane shows and what its program is.
pub struct Shell {
    terminal: Terminal,
    /// The binary its pty runs; `None` when it runs nothing.
    program: Option<PathBuf>,
    /// Its terminal's wake-ups; `None` while it is [`Shell::pending`].
    woken: Option<async_channel::Receiver<()>>,
    /// The run-on-open lines, typed once the pane exists.
    lines: Vec<String>,
    /// The folder it started in.
    pub cwd: std::path::PathBuf,
    /// When it started, in ms since the epoch: an agent's start report must be newer.
    started: u64,
    /// Why it runs without its account ([`Launch::account_error`]).
    pub account_error: Option<String>,
    /// An SSH pane's target, as its header names it ([`Launch::ssh_label`]).
    pub ssh_label: Option<String>,
    /// Why this pane did not start, or this SSH pane connect: it runs nothing
    /// ([`Shell::start_pane`]). What its pane says, then a line break and what its tooltip adds.
    pub refusal: Option<String>,
    /// The conversation its start resumes (`crate::resume`), which the pane remembers from the
    /// start: no status reaches it before the user's first prompt.
    pub resumed: Option<Thread>,
    /// The command it started without, not confirmed here ([`Launch::held`]).
    pub held: Option<String>,
    /// Its program's holder, when it runs in one (#765): attached to again if the connection is
    /// lost while the program runs.
    on_holder: Option<OnHolder>,
    /// Its program ran on while the app was closed ([`Shell::kept`]).
    pub attached: bool,
    /// What its agent did when the app was closed.
    pub left: Option<LeftState>,
    /// It did not start, and its pane belongs elsewhere now ([`crate::launch::Gone::goes_back`]).
    pub goes_back: bool,
}

impl Shell {
    /// Its program's process id; `None` when it runs nothing.
    pub fn pid(&self) -> Option<u32> {
        self.terminal.pid()
    }

    /// This shell, resuming `session`.
    pub fn resumed(self, session: Option<Thread>) -> Shell {
        Shell { resumed: session, ..self }
    }

    /// This shell, whose agent did `left` when the app was closed.
    pub fn left(self, left: Option<LeftState>) -> Shell {
        Shell { left, ..self }
    }

    /// A shell started as `launch` says, in `palette`: it answers a program's colour questions
    /// in it from the first byte.
    pub fn start(launch: Launch, palette: Palette) -> anyhow::Result<Shell> {
        let (wake, woken) = async_channel::bounded(1);
        let start = &launch.start;
        let started = epoch_now_ms();
        // #765: in a holder of its own where it can; where none starts, here as before. On the
        // caller's thread, never the UI's (#862): a holder's start may wait 10 s.
        // shortcut: a holder answers a program's colour questions in the base theme (its start
        // names a theme by id, #815); send it the palette if a kept pane looks wrong in a file's.
        let hold = launch.keep.as_ref().and_then(|keep| {
            let without = launch.account_error.as_deref().map(Err);
            let account = without.or_else(|| keep.account.as_deref().map(Ok));
            let size = || start.size();
            let held = keep.holders.spawn(&keep.leaf, account, &launch.spec, size, palette.base);
            held.inspect_err(|e| {
                if !start.is_unwanted() {
                    log::error!("{}: no holder, it runs in the app: {e}", keep.leaf);
                }
            })
            .ok()
        });
        if let (Some(keep), Some(_), Some(command)) = (&launch.keep, &hold, &launch.held) {
            keep.holders.note_held(&keep.leaf, Some(command));
        }
        let (terminal, on_holder) = match hold {
            Some(hold) => {
                let (terminal, on_holder) = hold.terminal(palette.terminal, wake, launch.guards)?;
                (terminal, Some(on_holder))
            }
            None => {
                let size = start.size().ok_or_else(|| anyhow::anyhow!("not wanted any more"))?;
                (Terminal::spawn(size, &launch.spec, palette.terminal, wake, launch.guards)?, None)
            }
        };
        Ok(Shell {
            terminal,
            program: Some(launch.spec.program),
            woken: Some(woken),
            lines: launch.lines,
            cwd: launch.spec.cwd,
            account_error: launch.account_error,
            ssh_label: launch.ssh_label,
            refusal: None,
            started,
            resumed: None,
            held: launch.held,
            on_holder,
            attached: false,
            left: None,
            goes_back: false,
        })
    }

    /// A pane whose program ran on in its holder while the app was closed (#765): its screen as
    /// the holder paints it. No line is typed and nothing is armed: it ran already.
    pub fn kept(kept: Kept, ssh_label: Option<String>, theme: Theme) -> anyhow::Result<Shell> {
        let (wake, woken) = async_channel::bounded(1);
        let Kept { hold, account_error, held, program, cwd, started, .. } = kept;
        let (terminal, on_holder) = hold.terminal(theme, wake, None)?;
        Ok(Shell {
            terminal,
            program: Some(program),
            woken: Some(woken),
            lines: Vec::new(),
            cwd,
            account_error,
            ssh_label,
            refusal: None,
            started,
            resumed: None,
            held,
            on_holder: Some(on_holder),
            attached: true,
            left: None,
            goes_back: false,
        })
    }

    /// A pane's shell from what its launch resolved to. A pane that cannot start (a shell this
    /// machine lacks, an SSH target that does not connect) keeps its place in the layout with a
    /// terminal that runs nothing and says why, an SSH pane never with a local shell, and is never
    /// dropped from the session or the workspace. `Err` only when not even that terminal opens.
    pub fn start_pane(
        launch: Result<Launch, String>,
        ssh_label: Option<String>,
        palette: Palette,
    ) -> Result<Shell, String> {
        let mut goes_back = false;
        let launch = launch.and_then(|mut launch| match launch.make_ready() {
            Ok(()) => Ok(launch),
            Err(gone) => {
                goes_back = gone.goes_back;
                Err(NOT_HERE.to_owned())
            }
        });
        // A local pane keeps its folder and why it runs without its account: its header says both.
        let local = launch.as_ref().ok().filter(|_| ssh_label.is_none());
        let cwd = local.map(|l| l.spec.cwd.clone());
        let account_error = local.and_then(|l| l.account_error.clone());
        let reason = match launch.map(|l| Shell::start(l, palette)) {
            Ok(Ok(shell)) => return Ok(shell),
            Ok(Err(e)) if ssh_label.is_some() => format!("Could not start ssh\n{e:#}"),
            Ok(Err(e)) => {
                match cwd.iter().any(|cwd| too_long_to_start_in(&cwd.to_string_lossy())) {
                    true => TOO_LONG.to_owned(),
                    false => format!("Could not start the shell\n{e:#}"),
                }
            }
            Err(reason) => reason,
        };
        let (wake, woken) = async_channel::bounded(1);
        let terminal =
            Terminal::not_started(GUESS, palette.terminal, wake).map_err(|e| format!("{e:#}"))?;
        Ok(Shell {
            terminal,
            program: None,
            woken: Some(woken),
            lines: Vec::new(),
            cwd: cwd.unwrap_or_else(|| trunkr_config::paths::home_dir().unwrap_or_default()),
            account_error,
            ssh_label,
            refusal: Some(reason),
            started: epoch_now_ms(),
            resumed: None,
            held: None,
            on_holder: None,
            attached: false,
            left: None,
            goes_back,
        })
    }

    /// The shell of a pane whose `launch` starts on another thread (#862): a terminal that runs
    /// nothing yet ([`Terminal::pending`]) and tells that start the pane's size, and what the pane
    /// shows from the start, why it cannot start too where the launch says so (#726: it is no
    /// running session); the one [`Shell::start_pane`] makes takes its place
    /// ([`TerminalView::started`]).
    // shortcut: a shell this machine lacks is known only once its spawn fails, on the start's
    // thread: until then its pane counts as running (#726). Look for it here if that is felt.
    pub fn pending(
        launch: &Result<Launch, String>,
        ssh_label: Option<String>,
        palette: Palette,
    ) -> Shell {
        let refusal = launch.as_ref().err().cloned();
        let launch = launch.as_ref().ok();
        let start = launch.map(|l| l.start.clone()).unwrap_or_default();
        Shell {
            terminal: Terminal::pending(GUESS, palette.terminal, move |size| start.sized(size)),
            program: None,
            woken: None,
            lines: Vec::new(),
            cwd: launch.map_or_else(
                || trunkr_config::paths::home_dir().unwrap_or_default(),
                |l| l.spec.cwd.clone(),
            ),
            account_error: launch.and_then(|l| l.account_error.clone()),
            ssh_label,
            refusal,
            started: epoch_now_ms(),
            resumed: None,
            held: launch.and_then(|l| l.held.clone()),
            on_holder: None,
            attached: false,
            left: None,
            goes_back: false,
        }
    }

    /// The shell of a pane between two programs, the last one in `cwd`: it runs nothing until
    /// another start takes its place, and remembers the conversation `thread` meanwhile.
    pub fn waiting(cwd: PathBuf, thread: Thread, palette: Palette) -> Shell {
        Shell { resumed: Some(thread), ..Shell::resting(cwd, palette) }
    }

    /// [`Self::waiting`], of a pane that is in no conversation.
    pub fn resting(cwd: PathBuf, palette: Palette) -> Shell {
        let pending = Shell::pending(&Err(String::new()), None, palette);
        Shell { cwd, refusal: None, ..pending }
    }

    /// This shell in the folder that `pane` names, where it did not start: its header says which
    /// one that is, not the home folder.
    pub fn named(mut self, pane: &PaneLaunch) -> Shell {
        if self.refusal.is_some()
            && pane.ssh.is_none()
            && let Some(folder) = &pane.cwd
        {
            self.cwd.clone_from(folder);
        }
        self
    }

    /// The run-on-open lines it types once its pane exists.
    #[cfg(test)]
    pub(crate) fn lines(&self) -> &[String] {
        &self.lines
    }

    /// A shell whose program shows `text` and runs until the returned sender sees its end (the
    /// shell dropped), for the window tests: what reaches it is its pane's `take_sent`.
    #[cfg(test)]
    pub(crate) fn silent(text: &str) -> (Shell, async_channel::Sender<()>) {
        let (wake, woken) = async_channel::bounded(1);
        let palette = Palette::builtin(trunkr_core::palette::ThemeId::default());
        let pending = Shell::pending(&Err(String::new()), None, palette);
        let shell = Shell { woken: Some(woken), refusal: None, ..pending };
        shell.terminal.feed_output(text.as_bytes());
        (shell, wake)
    }

    /// A shell on `terminal`, whose output `woken` tells, for the window tests.
    #[cfg(test)]
    pub(crate) fn attached_for_test(
        terminal: Terminal,
        woken: async_channel::Receiver<()>,
    ) -> Shell {
        Shell { terminal, woken: Some(woken), started: 1, ..Shell::idle() }
    }

    /// A shell that runs nothing, for the window tests: its terminal ends at once.
    #[cfg(test)]
    pub(crate) fn idle() -> Shell {
        let (wake, woken) = async_channel::bounded(1);
        let colours = *trunkr_core::palette::ThemeId::default().terminal();
        let terminal = Terminal::not_started(GUESS, colours, wake).unwrap();
        Shell {
            terminal,
            program: None,
            woken: Some(woken),
            lines: Vec::new(),
            cwd: PathBuf::new(),
            account_error: None,
            ssh_label: None,
            refusal: None,
            started: 0,
            resumed: None,
            held: None,
            on_holder: None,
            attached: false,
            left: None,
            goes_back: false,
        }
    }

    /// As [`Shell::idle`], on `program`, which ran on while the app was closed, for the window tests.
    #[cfg(test)]
    pub(crate) fn kept_for_test(program: &str) -> Shell {
        Shell { program: Some(program.into()), attached: true, ..Shell::idle() }
    }
}

pub enum PaneEvent {
    /// Clicked into: the workspace makes it the active pane.
    Focused,
    /// A key went into it: the user is at it.
    Looked,
    /// Keys, a paste or text reached its program: the user typed there (#860: not the find bar,
    /// zoom or a page of scrollback, which keep a pane an agent started its own).
    Typed,
    /// Their Enter went in at Claude's composer: a prompt of their own, not the answer a dialog in
    /// its place takes (#778).
    Prompted,
    /// Ctrl +, Ctrl -, Ctrl 0 in this pane: the workspace zooms (all panes or this one).
    Zoom(ZoomIntent),
    /// Its shell has exited.
    Exited,
    /// The Codex in it, on a server, is gone: its title says so.
    AgentLeft,
    /// Its shell printed something for the first time.
    FirstOutput,
    /// Its agent's status changed to this ([`TerminalView::pulse`]). Carried along: the events of
    /// one batch of output arrive after it, each with its own status.
    Status(Box<PulseInfo>),
    /// Its title says something else, whatever mark stands before it, or the first mark came before
    /// the same words: another topic, perhaps ([`TerminalView::claude_topic`]).
    Topic,
    /// Another program runs in its shell, or none any more ([`TerminalView::command`],
    /// [`TerminalView::ran_program`]).
    Command,
    /// A command that took long is over.
    Ran(trunkr_core::long_run::Ran),
    /// Output came a while ago and no agent has spoken yet: one may have started, and left its
    /// start report ([`TerminalView::wants_start_report`]).
    MayHaveStarted,
    /// Its output named a server of this computer, or said that a port is taken.
    NamesServer,
    /// Its shell reported a new local folder (OSC 7): terminal output, so untrusted.
    Cwd(std::path::PathBuf),
    /// A printed file path was clicked (#848): `rel` is a file under workspace `workspace`'s
    /// folder, checked when it was linked; the Files tab opens it at `line`, `col`.
    OpenPath { workspace: String, rel: String, line: Option<u32>, col: Option<u32> },
    /// A web address in it opens, the way the user chose.
    Web { url: String, way: WebWay },
    /// These lines of it go as a quote into the prompt of the agent in pane `to`, not sent.
    Quote { to: trunkr_core::layout::PaneId, text: String },
    /// A screenshot pasted into it while it runs ssh (#764): the workspace copies it to the host
    /// of the pane's profile, or refuses.
    PasteImageOnHost(std::sync::Arc<gpui::Image>),
    /// Its chat asks for something only the workspace can do.
    Chat(ChatAsks),
    /// The answer to what the user or its program did in it, for its header (`Workspace::hint`).
    /// `refused`: it did not work.
    Hint { text: SharedString, refused: bool },
}

/// Where a pane's printed paths lead (#848): its workspace's folder on this device, and the folder
/// its shell started in, which a relative path is read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathContext {
    pub workspace: String,
    pub root: PathBuf,
    pub base: PathBuf,
}

/// Asked whenever a path could be linked: the pane's [`PathContext`] now, or `None` where no path
/// is linked (an SSH pane's paths are on another machine). A plain tab's Files folder is the one
/// its pane's shell started in (#485).
pub type PathSource = Rc<dyn Fn(&App) -> Option<PathContext>>;

/// How long an answer about a printed path holds: output redrawn under a resting pointer asks again
/// and again, while a file made a moment later still links.
const PATH_ANSWER_TTL: Duration = Duration::from_secs(2);
/// Answers remembered at once.
const PATH_ANSWERS_MAX: usize = 256;

/// [`TerminalView::look_cwd`]'s state.
#[derive(Default)]
struct CwdLook {
    /// A look is under way.
    running: bool,
    /// Output came during it: one more after it.
    again: bool,
    /// The folder the last look told.
    last: Option<PathBuf>,
}

/// A look some time after output: one at a time, and one more when output came during it.
#[derive(Default)]
struct Look {
    running: bool,
    again: bool,
}

impl Look {
    /// Output came: whether a look is under way, which another one follows.
    fn asked(&mut self) -> bool {
        self.again = self.running;
        self.running
    }

    /// The look is over: whether another one follows.
    fn ended(&mut self) -> bool {
        self.running = std::mem::take(&mut self.again);
        self.running
    }
}

/// How old a list of the system's processes may be for a watch or a click.
pub const LIST_AGE: Duration = Duration::from_secs(2);

/// The moment `ago` back, [`LIST_AGE`] at most.
pub fn lately(ago: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(ago.min(LIST_AGE)).unwrap_or(now)
}

/// How often it may be looked for an agent's start report after output, and for how many of those:
/// each look waits as long as all before it.
const START_LOOK: Duration = Duration::from_secs(1);
const START_LOOKS: u32 = 64;
/// How far back a pane that ran on while the app was closed is read for a login: the line that says
/// that a server has no tmux stands over all an agent wrote since.
const KEPT_LINES: usize = 1000;
/// How long until it is read again: that takes some milliseconds, and it may never show a login.
pub const KEPT_LOOK: Duration = Duration::from_secs(2);

/// How long after output it is looked whether a question of Claude Code's stands on the screen.
const ASK_LOOK: Duration = Duration::from_millis(500);
/// How long after output it is looked what the pane's shell runs, and how long that must run on to
/// name the pane: most commands are over before.
const COMMAND_LOOK: Duration = Duration::from_secs(1);
/// How often it is looked while the last look saw what names the pane and its shell had no prompt
/// since: each look reads the system's list of processes, and a server may print without end.
const COMMAND_KEEP: Duration = Duration::from_secs(5);
/// How much sooner than the prompt was read a program can have started that was typed at it: one
/// that started before runs beside the shell.
#[cfg(windows)]
const PROMPT_LAG: Duration = Duration::from_millis(100);

/// Whether Claude Code's field to write in is on the screen of `terminal`.
fn writes_to_claude(terminal: &Terminal) -> bool {
    prompt_row(&terminal.screen_rows()).is_some()
}

/// Whether who said `info` is still there: neither its session nor the shell ended with it.
pub fn speaks(info: &PulseInfo) -> bool {
    info.status != Status::Exited && info.key != Some(Key::Idle)
}

/// [`TerminalView::look_command`]'s state.
#[derive(Default)]
struct CommandLook {
    /// The pane goes by its command.
    on: bool,
    running: bool,
    /// Output came during it: one more after it.
    again: bool,
    /// The program ran on while the app was closed: the first look is at once, and holds.
    ran_on: bool,
    /// What the last look saw.
    seen: Option<String>,
    /// When it was, and the shell's prompt before it.
    last: Option<(Instant, Option<std::time::SystemTime>)>,
    /// How long that ran.
    watch: trunkr_core::long_run::Watch,
    /// When it was asked to end from elsewhere: its end is no news.
    interrupted: Cell<Option<Instant>>,
}

/// How long a program that was asked to end gets for it.
const ENDS_IN: Duration = Duration::from_secs(10);

/// A program a shell runs, and when it was started, where the system says so.
type Runs = Option<(String, Option<std::time::SystemTime>)>;

/// What the shell with process id `pid` runs in front, in the words that name its pane. Asks the
/// system: off the UI thread.
#[cfg(windows)]
fn command_of(pid: u32, prompt: Option<std::time::SystemTime>, since: Instant) -> Runs {
    let front = |c: &trunkr_askpass::peer::Child| {
        prompt.is_none_or(|prompt| c.started + PROMPT_LAG > prompt)
    };
    let children = trunkr_askpass::peer::children(pid, since).into_iter().filter(front);
    let mut names = children.filter_map(|c| {
        let name = command_name::command_name(&command_name::split_line(&c.line))?;
        Some((name, Some(c.started)))
    });
    names.next()
}

#[cfg(not(windows))]
fn command_of(pid: u32, _: Option<std::time::SystemTime>, _: Instant) -> Runs {
    let name = command_name::command_name(&trunkr_term::foreground::foreground_args(pid)?)?;
    Some((name, None))
}

/// The process id of a shell that a test takes for one that runs nothing. No process has it.
#[cfg(test)]
const EMPTY_SHELL: u32 = i32::MAX as u32;
/// The same of a shell that a test takes for one with an OpenCode running in it.
#[cfg(test)]
const OPENCODE_SHELL: u32 = EMPTY_SHELL - 1;

/// Whether an agent runs in the shell with process id `pid` at `since` or later: a program it
/// started, or, where a shell can become one (`exec claude`), itself. Asks the system: off the UI
/// thread.
pub fn runs_one(pid: u32, since: Instant) -> bool {
    #[cfg(test)]
    if pid == EMPTY_SHELL {
        return false;
    }
    trunkr_askpass::peer::has_children(pid, since) || trunkr_term::foreground::became_agent(pid)
}

/// Whether the agent with id `id` runs in the shell with process id `pid`, which started or became it.
/// Asks the system: off the UI thread.
pub fn runs_agent(pid: u32, id: &str) -> bool {
    #[cfg(test)]
    if pid == OPENCODE_SHELL {
        return id == "opencode";
    }
    let is = |args: &[String]| {
        let name = command_name::command_name(args);
        name.and_then(|name| of_line(&name)).is_some_and(|def| def.id == id)
    };
    #[cfg(windows)]
    {
        let children = trunkr_askpass::peer::children(pid, Instant::now());
        children.iter().any(|child| is(&command_name::split_line(&child.line)))
    }
    #[cfg(not(windows))]
    trunkr_term::foreground::front_args(pid).is_some_and(|args| is(&args))
}

/// The answers about printed paths, for one [`PathContext`]: what each is on this disk.
#[derive(Default)]
struct PathAnswers {
    context: Option<PathContext>,
    answers: HashMap<String, (Instant, Option<Found>)>,
}

impl PathAnswers {
    /// What is remembered about `raw` for `context`, and whether it is still fresh; `None` when
    /// the disk was never asked. An old answer still links while the disk is asked again.
    fn known(&mut self, context: &PathContext, raw: &str) -> Option<(Option<Found>, bool)> {
        if self.context.as_ref() != Some(context) {
            self.context = Some(context.clone());
            self.answers.clear();
        }
        let (at, found) = self.answers.get(raw)?;
        Some((found.clone(), at.elapsed() < PATH_ANSWER_TTL))
    }

    /// Keeps what the disk said for `context`; nothing when the pane's folders changed meanwhile.
    fn learn(&mut self, context: &PathContext, answers: Vec<(String, Option<Found>)>) {
        if self.context.as_ref() != Some(context) {
            return;
        }
        let now = Instant::now();
        if self.answers.len() + answers.len() > PATH_ANSWERS_MAX {
            self.answers.retain(|_, (at, _)| now.duration_since(*at) < PATH_ANSWER_TTL);
            if self.answers.len() + answers.len() > PATH_ANSWERS_MAX {
                self.answers.clear();
            }
        }
        for (raw, found) in answers {
            self.answers.insert(raw, (now, found));
        }
    }
}

impl EventEmitter<PaneEvent> for TerminalView {}

struct Fonts {
    regular: Font,
    bold: Font,
    italic: Font,
    bold_italic: Font,
    /// Asked for a sign the terminal's font does not have, before the system picks one.
    signs: FontFallbacks,
}

/// Fonts whose signs are text in one colour: the system itself would take its emoji's.
const SIGN_FONTS: &[&str] = if cfg!(windows) {
    &["Segoe UI Symbol"]
} else if cfg!(target_os = "macos") {
    &[]
} else {
    &["DejaVu Sans", "Noto Sans Symbols2", "Noto Sans Symbols 2", "Noto Sans Symbols"]
};

impl Fonts {
    /// Those of the terminals' font as it is set now.
    fn now() -> Fonts {
        let regular = font(trunkr_ui::term_font());
        Fonts {
            bold: Font { weight: FontWeight::BOLD, ..regular.clone() },
            italic: Font { style: FontStyle::Italic, ..regular.clone() },
            bold_italic: Font {
                weight: FontWeight::BOLD,
                style: FontStyle::Italic,
                ..regular.clone()
            },
            signs: FontFallbacks::from_fonts(SIGN_FONTS.iter().map(|s| s.to_string()).collect()),
            regular,
        }
    }

    fn for_style(&self, style: &Style) -> &Font {
        match (style.bold, style.italic) {
            (false, false) => &self.regular,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }

    /// The font a text sign in `style` is drawn in.
    fn for_sign(&self, style: &Style) -> Font {
        Font { fallbacks: Some(self.signs.clone()), ..self.for_style(style).clone() }
    }
}

/// When the cursor last moved or a key was typed (the blink starts over, shown), and where the
/// cursor was drawn, to see it move.
#[derive(Clone, Copy)]
struct Blink {
    restarted: std::time::Instant,
    at: Option<(usize, usize)>,
}

impl Blink {
    fn shown(&self) -> bool {
        CursorBlink::shown(self.restarted.elapsed().as_millis() as u64)
    }
}

/// How long a pane's new size must hold before the shell and the history follow it (#201): a
/// drag of the window's edge or a divider, or a zoom, changes it every few pixels, and each change
/// rewraps the whole history on the UI thread. Meanwhile the old grid is drawn, cut at the edge.
const RESIZE_SETTLE: Duration = Duration::from_millis(80);

/// Where the grid sits in the window and how big it is, as of the last frame.
#[derive(Clone, Copy, Default)]
struct Placement {
    origin: Point<Pixels>,
    /// The terminal's size, in cells.
    grid: (u16, u16),
    /// The size the pane has room for while it differs, and whether it held [`RESIZE_SETTLE`].
    wanted: Option<((u16, u16), bool)>,
    /// The grid area's width, inside the padding.
    width: Pixels,
    /// How much wider and higher the pane is about to be, while its card glides.
    way: Option<(f32, f32)>,
}

/// What a frame does with the size its pane has room for.
#[derive(Debug, PartialEq, Eq)]
enum Settle {
    /// The shell and the history follow it now.
    Resize,
    /// A size not seen yet: it has to hold [`RESIZE_SETTLE`] first (the caller starts the timer,
    /// which marks it held).
    Wait,
    Keep,
}

/// Updates `p` for a frame with room for `grid`: the first frame sizes the shell at once, a later
/// one only once that size held.
fn settle(p: &mut Placement, grid: (u16, u16)) -> Settle {
    if grid == p.grid {
        p.wanted = None;
        Settle::Keep
    } else if p.grid == (0, 0) || p.wanted == Some((grid, true)) {
        p.grid = grid;
        p.wanted = None;
        Settle::Resize
    } else if p.wanted.map(|(wanted, _)| wanted) != Some(grid) {
        p.wanted = Some((grid, false));
        Settle::Wait
    } else {
        Settle::Keep
    }
}

/// Updates `p` for a frame of a pane on its way to a size with room for `grid`: a terminal keeps the
/// size it has until the pane is there, and a new one starts in the one it will have.
fn settle_on_way(p: &mut Placement, grid: (u16, u16)) -> Settle {
    if p.grid == (0, 0) {
        return settle(p, grid);
    }
    p.wanted = (grid != p.grid).then_some((grid, true));
    Settle::Keep
}

pub struct TerminalView {
    terminal: Rc<Terminal>,
    /// Its agent as a chat, shown in place of the terminal.
    chat: Option<chat::Shown>,
    /// The binary its pty runs, which a dropped path is quoted for (`file_paste`).
    program: Option<PathBuf>,
    focus: FocusHandle,
    /// The last key pressed while the pane had the keyboard.
    pressed: Option<String>,
    fonts: Rc<Fonts>,
    font_size: f32,
    /// A size of this pane's own (per-pane zoom); `None` = it follows the global size.
    pub font_override: Option<f32>,
    cell: Size<Pixels>,
    placement: Rc<Cell<Placement>>,
    blink: Rc<Cell<Blink>>,
    selecting: bool,
    /// While a selection is dragged (#893): where the pointer last was, inside the pane or not,
    /// and the steps that scroll the view while it is above or below the pane.
    drag_at: Option<Point<Pixels>>,
    drag_scroll: Option<gpui::Task<()>>,
    /// The button whose press went to the program: its drags and its release go there too.
    reported: Option<Button>,
    /// The web link under the pointer, and where the pointer is (to look again after output).
    link: Option<Link>,
    pointer: Option<Point<Pixels>>,
    /// The link a left press landed on: a release on the same link opens it.
    link_down: Option<Target>,
    /// Where printed paths lead; `None` until the workspace says (no path is linked then).
    paths: Option<PathSource>,
    /// Who a selection can be quoted to; asked when the menu opens.
    agents: Option<menu::AgentSource>,
    /// The card that asks where a link opens.
    ask: Option<ask_link::AskLink>,
    path_answers: PathAnswers,
    /// The disk being asked about printed paths, off the UI thread: one lookup at a time.
    path_lookup: Option<gpui::Task<()>>,
    /// The last line looked at for a link, for which folders, and its link: a resting pointer
    /// over a busy pane, or a move inside one cell, asks nothing again.
    last_link: Option<(LogicalLine, Option<PathContext>, Option<Link>)>,
    /// A link click waiting out a double-click ([`PATH_OPEN_DELAY_MS`]); a press drops it.
    path_open: Option<gpui::Task<()>>,
    /// The last press stayed with the terminal: no program took it.
    press_local: bool,
    find: Option<FindBar>,
    /// Wheel movement not yet worth a whole line.
    scroll_rest: f32,
    thumb: thumb::Thumb,
    /// The agent's status as the last Pulse line, an Esc, or Codex's title left it.
    pulse: Option<PulseInfo>,
    /// What tells how long a question of Claude Code's stands, and the looks at the screen for it.
    asking: Asking,
    ask_look: Look,
    /// The title the program set, as last read for its status.
    title: Option<String>,
    /// What its titles say of a Codex's end.
    codex_titles: CodexTitles,
    /// What runs in here is on a server.
    on_server: bool,
    /// The agent said that it quits, and nothing since ([`Self::took_leave`]).
    leaves: bool,
    /// The process that a test takes for its program's.
    #[cfg(test)]
    pretended_pid: Option<u32>,
    /// The agent this pane was started with, until it ended.
    by_line: Option<&'static AgentDef>,
    /// The program in here is Codex: its title spun as Codex's does ([`Self::is_codex`]).
    codex: bool,
    /// A look is under way whether a program's working or blocked status still has its program.
    program_watch: bool,
    /// The look at the foreground process's folder (#1036): one at a time, again after output.
    cwd_look: CwdLook,
    /// What its shell runs, as the pane's name says it, and the look at that.
    command: Option<SharedString>,
    command_look: CommandLook,
    /// Text the user typed that no Enter took yet ([`Self::has_draft`]).
    draft: Cell<bool>,
    /// The same whatever program it is ([`Self::may_hold_words`]).
    typed: Cell<bool>,
    /// When it was read last as far back as [`KEPT_LINES`].
    read_back: Cell<Option<Instant>>,
    /// Whether the pane's shell ran a program when it was last looked at ([`Self::ran_program`]).
    busy: Cell<bool>,
    /// Who said the status is gone: it stays only to be seen, and the pane goes by what its shell
    /// runs.
    left: bool,
    /// The look whether a program that rests is still there ([`Self::look_rested`]).
    rest_look: Look,
    /// The look for the start report of an agent ([`Self::look_start`]).
    start_look: Look,
    /// A window drew it last time, and no frame since was without it.
    on_screen: Cell<bool>,
    /// When the shell started and when the last status came, in ms since the epoch (0: none).
    started: u64,
    status_at: u64,
    /// The same for the last status that was more than a program's own word
    /// ([`Self::program_says`]).
    spoke_at: u64,
    /// What the IME is composing, drawn at the cursor until it is committed.
    composing: Option<String>,
    /// The cursor's cell in the window as of the last frame: where the IME puts its window.
    caret: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The window it was last drawn in: a torn-off pane's own. gpui hands its tasks the last
    /// window whose frame read it, for a torn-off pane often the main one (#417).
    drawn_in: Option<gpui::AnyWindowHandle>,
    /// Its program runs in a holder of its own (#765): a quit may leave it running.
    on_holder: bool,
    /// What it says may be of an agent that ended while the app was closed ([`Self::ran_on`]).
    ran_on: bool,
    _blur: Subscription,
    _focus: Subscription,
}

/// The program's name for a gpui button; `None` for the side buttons xterm does not report.
fn report_button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        _ => None,
    }
}

/// #765: the connection to a pane's holder went while its program ran (no exit came): the pane
/// attaches again, `woken` then the new terminal's. Never twice within [`REATTACH_GAP`]: what
/// keeps ending it does not make it spin. One that fails while the holder runs on is tried
/// again (#809): the pane does not show as ended, so an SSH pane starts no second ssh. A close
/// while it waits ends the holder through the dead terminal, which ends it by its process.
async fn reattach(
    view: &gpui::WeakEntity<TerminalView>,
    woken: &mut async_channel::Receiver<()>,
    holder: &mut Option<(OnHolder, Instant)>,
    cx: &mut gpui::AsyncWindowContext,
) -> bool {
    let Some((mut on_holder, attached)) = holder.take() else { return false };
    let theme = view
        .update(cx, |view, _| view.terminal.exit_code().is_none().then(|| view.terminal.theme()));
    let Ok(Some(mut theme)) = theme else { return false };
    let mut wait = REATTACH_GAP.saturating_sub(attached.elapsed());
    loop {
        if !wait.is_zero() {
            cx.background_executor().timer(wait).await;
            // The user may pick another theme while it waits: each try takes the pane's of now.
            theme = view.update(cx, |view, _| view.terminal.theme()).unwrap_or(theme);
        }
        wait = REATTACH_GAP;
        let (wake, next) = async_channel::bounded(1);
        let tried = cx.background_executor().spawn(async move {
            let again = on_holder.reattach(theme, wake);
            (on_holder, again)
        });
        let (tried, again) = tried.await;
        on_holder = tried;
        match again {
            Ok((terminal, on_holder)) => {
                if view.update(cx, |view, cx| view.reattached(terminal, cx)).is_err() {
                    return false;
                }
                (*woken, *holder) = (next, Some((on_holder, Instant::now())));
                return true;
            }
            Err(true) if view.upgrade().is_some() => {}
            // Closed while it tried, before the dead terminal could end the holder again.
            Err(true) => {
                on_holder.end();
                return false;
            }
            Err(false) => return false,
        }
    }
}

/// The key that keeps a click in the terminal although a program has the mouse (xterm's
/// `shouldForceSelection`): Option on macOS, Shift elsewhere.
fn forces_local(modifiers: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") { modifiers.alt } else { modifiers.shift }
}

/// What a right-click does where it is the terminal's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RightClick {
    Menu,
    /// `rightClickPaste`.
    Pastes,
}

/// Whether a press goes to the program that has the mouse. Not a right-click in an SSH pane: a
/// remote program cannot read this clipboard, and one that heard the click would take the paste as
/// keys for its menu (tmux's: X kills the pane). Nor one that opens the menu over an agent, whose
/// own right-click only pastes, as the menu does.
fn press_goes_to_program(
    program_has_mouse: bool,
    right: Option<RightClick>,
    agent: bool,
    target: impl FnOnce() -> Result<PasteTarget, PathPasteRefusal>,
) -> bool {
    let ours = || match right {
        None => false,
        Some(RightClick::Menu) if agent => true,
        Some(_) => target() == Ok(PasteTarget::Remote),
    };
    program_has_mouse && !ours()
}

impl TerminalView {
    /// A pane for `shell` in `font_size` points; its run-on-open lines are typed into it.
    pub fn new(shell: Shell, font_size: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fonts = Fonts::now();
        let cell = cell_size(font_size, window.text_system());

        let on_server = shell.ssh_label.is_some();
        let Shell { terminal, program, woken, lines, started, on_holder, attached, .. } = shell;
        let on_a_holder = on_holder.is_some();
        // `settings.scrollback`; the repair on load keeps it to the choices Settings has.
        let scrollback = crate::config::setting_value(cx, "scrollback").and_then(|v| v.as_u64());
        terminal.set_scrollback(scrollback.unwrap_or(10_000) as usize);
        terminal.set_cursor(CursorLook::of(crate::config::settings(cx)));
        if let Some(woken) = woken {
            Self::run(&terminal, woken, on_holder, lines, Vec::new(), window, cx);
        }
        // The blink: a frame at each turn while this pane blinks, else a look every interval.
        cx.spawn_in(window, async move |view, cx| {
            loop {
                let wait = view.update_in(cx, |view, window, cx| {
                    if !view.blinks_where_drawn(window, cx) {
                        return CursorBlink::INTERVAL_MS;
                    }
                    cx.notify();
                    let since = view.blink.get().restarted.elapsed().as_millis() as u64;
                    CursorBlink::next_toggle_in(since)
                });
                // No window for it for a moment (see `run`'s output loop): it looks again.
                let wait = match wait {
                    Ok(wait) => wait,
                    Err(_) if view.upgrade().is_some() => CursorBlink::INTERVAL_MS,
                    Err(_) => return,
                };
                cx.background_executor().timer(Duration::from_millis(wait + 2)).await;
            }
        })
        .detach();

        let focus = cx.focus_handle();
        // A program that asked hears the keyboard come and go, the window's (de)activation
        // included (gpui's focus events). A composition is the pane's while it has the keyboard;
        // the IME goes on elsewhere.
        let blur = cx.on_blur(&focus, window, |this: &mut Self, _, cx| {
            this.terminal.report_focus(false);
            // A drag's release may never come here once the pane lost the keys (a tab switch, the
            // window in the back): it must not scroll on by itself (#893).
            this.end_drag();
            this.pressed = None;
            if this.composing.take().is_some() {
                cx.notify();
            }
        });
        let focused = cx.on_focus(&focus, window, |this: &mut Self, _, cx| {
            this.terminal.report_focus(true);
            // An empty find bar goes once the terminal has the keys again, however they came
            // back: from the field, or by way of a dialog or Home (#892).
            if this.find.as_ref().is_some_and(|f| f.field.read(cx).text(cx).is_empty()) {
                this.drop_find(cx);
            }
        });
        Self {
            terminal: Rc::new(terminal),
            chat: None,
            program,
            focus,
            pressed: None,
            fonts: Rc::new(fonts),
            font_size,
            font_override: None,
            cell,
            // Grid (0, 0): the first frame always sizes the shell, cell size included.
            placement: Rc::new(Cell::new(Placement::default())),
            blink: Rc::new(Cell::new(Blink { restarted: std::time::Instant::now(), at: None })),
            selecting: false,
            drag_at: None,
            drag_scroll: None,
            reported: None,
            link: None,
            pointer: None,
            link_down: None,
            paths: None,
            agents: None,
            ask: None,
            path_answers: PathAnswers::default(),
            path_lookup: None,
            last_link: None,
            path_open: None,
            press_local: true,
            find: None,
            scroll_rest: 0.0,
            thumb: thumb::Thumb::default(),
            pulse: None,
            asking: Asking::default(),
            ask_look: Look::default(),
            title: None,
            codex_titles: CodexTitles::default(),
            on_server,
            leaves: false,
            #[cfg(test)]
            pretended_pid: None,
            by_line: None,
            codex: false,
            program_watch: false,
            cwd_look: CwdLook::default(),
            command: None,
            command_look: CommandLook { ran_on: attached, ..CommandLook::default() },
            draft: Cell::new(false),
            typed: Cell::new(false),
            read_back: Cell::default(),
            busy: Cell::new(true),
            left: false,
            rest_look: Look::default(),
            start_look: Look::default(),
            on_screen: Cell::new(false),
            started,
            status_at: 0,
            spoke_at: 0,
            composing: None,
            caret: Rc::new(Cell::new(None)),
            drawn_in: None,
            on_holder: on_a_holder,
            ran_on: attached,
            _blur: blur,
            _focus: focused,
        }
    }

    /// Its program runs (#862): the shell started for this pane while it showed a
    /// [`Shell::pending`] takes its place, in the pane's theme of now and sized at the next
    /// frame. What the user typed meanwhile follows the run-on-open lines.
    pub fn started(&mut self, shell: Shell, window: &mut Window, cx: &mut Context<Self>) {
        let Shell { terminal, program, woken, lines, started, on_holder, attached, .. } = shell;
        (self.command_look.ran_on, self.ran_on) = (attached, attached);
        terminal.set_theme(self.terminal.theme());
        let typed = self.terminal.take_typed();
        (self.program, self.started, self.on_holder) = (program, started, on_holder.is_some());
        if let Some(woken) = woken {
            Self::run(&terminal, woken, on_holder, lines, typed, window, cx);
        }
        self.reattached(terminal, cx);
    }

    /// Types `lines`, then `typed`, into `terminal`, its program's, and follows its output until
    /// it ends.
    fn run(
        terminal: &Terminal,
        woken: async_channel::Receiver<()>,
        on_holder: Option<OnHolder>,
        lines: Vec<String>,
        typed: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // In order, setup first; the shell's line discipline holds them until it reads.
        for line in lines {
            terminal.input(format!("{line}\r").as_bytes());
        }
        if !typed.is_empty() {
            terminal.input(&typed);
        }
        cx.spawn_in(window, async move |view, cx| {
            let (mut woken, mut holder) = (woken, on_holder.map(|h| (h, Instant::now())));
            let mut first = true;
            let mut retry = false;
            while retry
                || woken.recv().await.is_ok()
                || reattach(&view, &mut woken, &mut holder, cx).await
            {
                cx.background_executor().timer(if retry { NO_WINDOW_RETRY } else { BATCH }).await;
                let updated = view.update_in(cx, |view, window, cx| {
                    if std::mem::take(&mut first) {
                        cx.emit(PaneEvent::FirstOutput);
                    }
                    if let Some(text) = view.terminal.take_clipboard_write() {
                        view.program_copied(text, window, cx);
                    }
                    if view.terminal.take_cwd_change()
                        && let Some(dir) = view.terminal.reported_cwd()
                    {
                        view.check_cwd(dir, cx);
                    }
                    view.look_cwd(cx);
                    view.look_command(cx);
                    if view.terminal.take_names_server() {
                        cx.emit(PaneEvent::NamesServer);
                    }
                    // Output can move the text under a resting pointer.
                    if let Some(at) = view.pointer {
                        view.hover_link(at, cx);
                    }
                    view.take_pulse(cx);
                    view.take_title(cx);
                    view.look_start(cx);
                    view.look_rested(cx);
                    view.look_asked(cx);
                    // One in a tab behind another is drawn anew when it is shown again. A notify
                    // would draw the window, which reads every pane, for output nobody sees.
                    if view.on_screen.get() {
                        cx.notify();
                    }
                });
                // The window that drew it last closed (a torn-off pane back in its tab): gpui
                // knows no window for it until a frame draws it again. This batch is taken again
                // shortly; only a pane that is gone ends the loop (#417).
                retry = updated.is_err();
                if retry && view.upgrade().is_none() {
                    return;
                }
            }
            let _ = view.update(cx, |_, cx| cx.emit(PaneEvent::Exited));
        })
        .detach();
    }

    /// Whether a program has all of the terminal to itself (the alternate screen).
    pub fn has_whole_screen(&self) -> bool {
        self.terminal.alt_screen()
    }

    /// Its card glides: how far each of its edges still has to go; `None`: it is where it belongs.
    /// Whether that is new. Its program hears of the new size once that is so.
    pub fn set_way(&self, way: Option<[f32; 4]>) -> bool {
        let mut p = self.placement.get();
        let before = p.way;
        p.way = way.map(|[left, top, right, bottom]| (right - left, bottom - top));
        self.placement.set(p);
        before != p.way
    }

    /// The columns and rows it is drawn with, for the tests.
    #[cfg(test)]
    pub fn drawn_size(&self) -> (u16, u16) {
        self.placement.get().grid
    }

    /// One cell of its font.
    pub fn cell(&self) -> Size<Pixels> {
        self.cell
    }

    /// Its terminal on its holder again (#765), from that holder's paint: sized at the next frame.
    fn reattached(&mut self, terminal: Terminal, cx: &mut Context<Self>) {
        let scrollback = crate::config::setting_value(cx, "scrollback").and_then(|v| v.as_u64());
        terminal.set_scrollback(scrollback.unwrap_or(10_000) as usize);
        self.terminal = Rc::new(terminal);
        self.placement.set(Placement { grid: (0, 0), wanted: None, ..self.placement.get() });
        cx.notify();
    }

    /// Tells the folder the shell reported once it proved to be one: asked off the UI thread, as
    /// the program picks the path (a disconnected drive or a hung mount blocks the check).
    fn check_cwd(&self, dir: PathBuf, cx: &mut Context<Self>) {
        let probe = dir.clone();
        let is_dir = cx.background_executor().spawn(async move { probe.is_dir() });
        cx.spawn(async move |view, cx| {
            if !is_dir.await {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                // A later report came meanwhile: its own check tells it.
                if view.terminal.reported_cwd().as_ref() == Some(&dir) {
                    cx.emit(PaneEvent::Cwd(dir));
                }
            });
        })
        .detach();
    }

    /// After output, the folder the OS says the pane's foreground process (or its shell) is in,
    /// for a shell that sends no OSC 7 (#1036): zsh, bash. One look at a time, the next at least
    /// 500 ms later and only if output came meanwhile, off the UI thread. Not once the shell
    /// reported a folder itself: its reports are followed. Unix only (`trunkr_term::foreground`).
    fn look_cwd(&mut self, cx: &mut Context<Self>) {
        if !cfg!(unix) || self.terminal.reported_cwd().is_some() {
            return;
        }
        if self.cwd_look.running {
            self.cwd_look.again = true;
            return;
        }
        let Some(pid) = self.terminal.pid() else { return };
        self.cwd_look.running = true;
        cx.spawn(async move |view, cx| {
            loop {
                let dir = cx
                    .background_spawn(async move {
                        let dir = trunkr_term::foreground::foreground_cwd(pid)?;
                        let plausible = osc7_path_plausible(&dir.to_string_lossy());
                        (plausible && dir.is_dir()).then_some(dir)
                    })
                    .await;
                let again = view.update(cx, |view, cx| {
                    let look = &mut view.cwd_look;
                    if let Some(dir) = dir
                        && look.last.as_ref() != Some(&dir)
                        && view.terminal.reported_cwd().is_none()
                    {
                        look.last = Some(dir.clone());
                        cx.emit(PaneEvent::Cwd(dir));
                    }
                    let look = &mut view.cwd_look;
                    look.running = std::mem::take(&mut look.again);
                    look.running
                });
                if !again.unwrap_or(false) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
        })
        .detach();
    }

    /// Whether this pane goes by the program its shell runs: not over SSH nor in WSL, where that
    /// is ssh or the way into Linux.
    pub fn goes_by_command(&mut self, on: bool) {
        self.command_look.on = on;
    }

    /// The program its shell runs, "npm run dev".
    pub fn command(&self) -> Option<SharedString> {
        self.command.clone()
    }

    #[cfg(test)]
    pub(crate) fn runs_for_test(&mut self, command: Option<&str>, cx: &mut Context<Self>) {
        self.command = command.map(|command| command.to_owned().into());
        cx.emit(PaneEvent::Command);
    }

    /// After output, what the pane's shell runs now. One look at a time, off the UI thread. A
    /// program is told once a second look sees it still, one that ran on while the app was closed by
    /// the first, which waits for nothing; that none runs any more at once. Nothing to
    /// look for while an agent speaks: the pane goes by that one.
    fn look_command(&mut self, cx: &mut Context<Self>) {
        if !self.command_look.on || !self.left && self.pulse.as_ref().is_some_and(speaks) {
            self.command_look.watch.forget();
            return;
        }
        if self.command_look.running {
            self.command_look.again = true;
            return;
        }
        let Some(pid) = self.terminal.pid() else { return };
        self.command_look.running = true;
        let mut at_once = std::mem::take(&mut self.command_look.ran_on);
        cx.spawn(async move |view, cx| {
            loop {
                let since = Instant::now();
                if !at_once {
                    cx.background_executor().timer(COMMAND_LOOK).await;
                }
                let Ok((early, prompt)) = view.update(cx, |view, _| {
                    let prompt = view.terminal.prompt_at();
                    let look = &mut view.command_look;
                    let named =
                        view.command.is_some() && view.command.as_deref() == look.seen.as_deref();
                    let early = look.last.is_some_and(|(at, before)| {
                        named && prompt.is_some() && prompt == before && at.elapsed() < COMMAND_KEEP
                    });
                    if !early {
                        look.again = false;
                        look.last = Some((Instant::now(), prompt));
                    }
                    (early, prompt)
                }) else {
                    return;
                };
                if early {
                    continue;
                }
                let runs = cx.background_spawn(async move { command_of(pid, prompt, since) }).await;
                let holds = std::mem::take(&mut at_once);
                let again = view.update(cx, |view, cx| {
                    view.look_long(runs.as_ref(), prompt, cx);
                    let runs = runs.map(|(name, _)| name);
                    let settled = holds || runs.is_none() || runs == view.command_look.seen;
                    view.command_look.seen = runs.clone();
                    if settled && view.command.as_deref() != runs.as_deref() {
                        view.command = runs.map(SharedString::from);
                        cx.emit(PaneEvent::Command);
                    }
                    let look = &mut view.command_look;
                    look.running = !settled || std::mem::take(&mut look.again);
                    look.running
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Its card is where it belongs from this frame on.
    pub fn arrive(&self) {
        let mut p = self.placement.get();
        p.way = p.way.map(|_| (0.0, 0.0));
        self.placement.set(p);
    }

    /// What its shell runs as of a look, `prompt` having been its last: whether a command that took
    /// long is over ([`PaneEvent::Ran`]). An agent says that itself.
    fn look_long(
        &mut self,
        runs: Option<&(String, Option<std::time::SystemTime>)>,
        prompt: Option<std::time::SystemTime>,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::SystemTime::now();
        let runs = runs.map(|(name, started)| (name.as_str(), *started));
        let over = self.command_look.watch.look(runs, prompt, now);
        let failed = self.terminal.take_failed();
        let Some((command, took)) = over.filter(|(name, _)| of_line(name).is_none()) else {
            return;
        };
        if self.command_look.interrupted.take().is_some_and(|at| at.elapsed() < ENDS_IN) {
            return;
        }
        let failed = failed.unwrap_or(false);
        cx.emit(PaneEvent::Ran(trunkr_core::long_run::Ran { command, took, failed }));
    }

    /// Where this pane's printed paths lead, asked whenever one could be linked.
    pub fn set_path_source(&mut self, source: PathSource) {
        self.paths = Some(source);
    }

    /// Its program's process id; `None` while it runs nothing.
    pub fn pid(&self) -> Option<u32> {
        #[cfg(test)]
        if self.pretended_pid.is_some() {
            return self.pretended_pid;
        }
        self.terminal.pid()
    }

    /// As if its program were a shell that runs nothing.
    #[cfg(test)]
    pub(crate) fn pretend_empty(&mut self) {
        self.pretended_pid = Some(EMPTY_SHELL);
    }

    /// As if its program were the process `pid`.
    #[cfg(test)]
    pub(crate) fn pretend_pid(&mut self, pid: u32) {
        self.pretended_pid = Some(pid);
    }

    /// As if its program were a shell with an OpenCode running in it.
    #[cfg(test)]
    pub(crate) fn pretend_opencode(&mut self) {
        self.pretended_pid = Some(OPENCODE_SHELL);
    }

    /// As if its shell were there and nobody had said anything yet: one that never started says that
    /// it ended.
    #[cfg(test)]
    pub(crate) fn pretend_silent(&mut self) {
        self.pulse = None;
    }

    /// The program's exit code, once it has ended.
    pub fn exit_code(&self) -> Option<u32> {
        self.terminal.exit_code()
    }

    /// Whether its program runs on when the app ends (#765): a terminal's in a holder of its own, a
    /// chat's while it is at something.
    pub fn on_holder(&self) -> bool {
        self.chat.as_ref().map_or(self.on_holder, |chat| chat.face.outlives.get())
    }

    /// The shell its program is, if it is one of those there are to pick.
    pub fn shell_kind(&self) -> Option<ShellKind> {
        ShellKind::of_program(self.program.as_deref()?)
    }

    /// Whether its program ran on while the app was closed, and no agent was seen to end here since:
    /// what its terminal says of one is from then.
    pub fn ran_on(&self) -> bool {
        self.ran_on
    }

    /// Whether the agent's last word was that it quits, where its status does not say so: a program
    /// says that of itself (OSC 7501), and an agent that reports through its hook does too, which may
    /// have no time left for it.
    pub fn took_leave(&self) -> bool {
        self.leaves
    }

    /// Its program ran on while the app was closed.
    pub(crate) fn has_run_on(&mut self) {
        self.ran_on = true;
    }

    /// As if its program ran in a holder, for the window tests of the quit.
    #[cfg(test)]
    pub(crate) fn pretend_on_holder(&mut self) {
        self.on_holder = true;
        self.chat.iter().for_each(|chat| chat.face.outlives.set(true));
    }

    /// The end of an SSH pane's output, where ssh prints why it ended (#108). Not the screen's: tmux
    /// leaves its status line at the bottom.
    pub fn output_tail(&self) -> Option<String> {
        self.terminal.output_tail()
    }

    /// The row the cursor stands in, over the terminal's whole width, as drawn last; none once the
    /// program has ended.
    pub fn cursor_row(&self) -> Option<Bounds<Pixels>> {
        let cell = self.caret.get().filter(|_| self.terminal.exit_code().is_none())?;
        let grid = self.placement.get();
        let at = point(grid.origin.x, cell.top());
        Some(Bounds::new(at, size(grid.width, cell.size.height)))
    }

    /// Whether its ssh is through the login: tmux has the whole screen, or a session speaks. A pane
    /// that ran on while the app was closed says so in what it still shows, read every [`KEPT_LOOK`].
    pub fn logged_in(&self, now: Instant) -> bool {
        if self.terminal.alt_screen() {
            return true;
        }
        if let Some(tail) = self.output_tail() {
            return logged_in(&tail);
        }
        if self.read_back.get().is_some_and(|last| now.duration_since(last) < KEPT_LOOK) {
            return false;
        }
        self.read_back.set(Some(now));
        logged_in(&self.tail_text(KEPT_LINES))
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Whether a key typed now goes to its program, or into its chat with nothing open there that
    /// takes keys itself.
    pub fn keys_at_agent(&self, window: &Window, cx: &App) -> bool {
        match &self.chat {
            Some(chat) => chat.view.read(cx).keys_at_agent(window, cx),
            None => self.focus.is_focused(window),
        }
    }

    /// The last `lines` rows of its output, scrollback included (#439).
    pub fn tail_text(&self, lines: usize) -> String {
        self.terminal.tail_text(lines)
    }

    /// An SSH pane whose start command waits for the login ([`Terminal::logging_in`]).
    pub fn logging_in(&self) -> bool {
        self.terminal.logging_in()
    }

    /// What the screen shows, a line per row.
    #[cfg(test)]
    pub fn screen_text(&self) -> String {
        let rows = self.terminal.frame().rows;
        let line = |r: &trunkr_term::Row| r.segments.iter().map(|s| s.text.as_str()).collect();
        rows.iter().map(line).collect::<Vec<String>>().join("\n")
    }

    /// Types `text` into the shell, as the user's keys would.
    pub fn type_text(&self, text: &str) {
        self.note_typed(text.as_bytes());
        self.terminal.input(text.as_bytes());
    }

    /// Presses Ctrl+C in it.
    pub fn interrupt(&self) {
        self.command_look.interrupted.set(Some(Instant::now()));
        self.type_text("\u{3}");
    }

    /// Has the shell bring its last command back to the prompt, which runs nothing yet.
    pub fn recall(&self) {
        self.terminal.input(b"\x1b[A");
    }

    /// `bytes` typed into the pane, by the user or for them, as far as its prompt's draft goes
    /// ([`draft_after`]).
    fn note_typed(&self, bytes: &[u8]) {
        let after = draft_after(bytes, self.draft.get(), || self.shows_claude_composer());
        self.draft.set(after);
        // A key that answers its question is no word for its prompt.
        let asks = || self.pulse().is_some_and(|info| info.status == Status::Waiting);
        let typed = !bytes.ends_with(b"\r") && draft_after(bytes, self.typed.get(), || !asks());
        self.typed.set(typed);
    }

    /// Whether the pane's shell has a program running; `None` where no shell runs. It reads the
    /// system's list of processes, unless somebody did at `since` or later.
    pub fn runs_program(&self, since: Instant) -> Option<bool> {
        if let Some(runs) = self.chat_runs() {
            return Some(runs);
        }
        let busy = trunkr_askpass::peer::has_children(self.terminal.pid()?, since);
        self.busy.set(busy);
        Some(busy)
    }

    /// The same as it was last seen, for what is drawn: a program that told its status runs until a
    /// look says that it ended.
    pub fn ran_program(&self) -> Option<bool> {
        self.chat_runs().or_else(|| self.terminal.pid().map(|_| self.busy.get()))
    }

    /// A look said whether the shell has a program running: what is drawn of it follows.
    pub fn note_program(&self, busy: bool, cx: &mut Context<Self>) {
        if self.busy.replace(busy) != busy {
            cx.emit(PaneEvent::Command);
        }
    }

    /// The window drew a frame without it.
    pub fn off_screen(&self) {
        self.on_screen.set(false);
    }

    /// Whether the user typed text into this pane that no Enter (or Ctrl+C) has taken since: their
    /// words may wait in the program's prompt (#761).
    pub fn has_draft(&self) -> bool {
        self.chat.as_ref().map_or(self.draft.get(), |chat| chat.face.draft.get())
    }

    /// Whether the user's words may wait in the prompt of `agent`, which runs here. Where nobody can
    /// tell that prompt on the screen, any text counts that no Enter has taken since.
    pub fn holds_words(&self, agent: &AgentDef) -> bool {
        self.has_draft() || !agent.prompt_ready && self.chat.is_none() && self.typed.get()
    }

    /// Whether such words still stand in Claude's prompt: they end with the pane.
    pub fn has_unsent(&self) -> bool {
        if let Some(chat) = &self.chat {
            return chat.face.unsent.get();
        }
        self.has_draft() && has_unsent(&self.terminal.screen_rows())
    }

    #[cfg(test)]
    pub fn set_draft(&self, draft: bool) {
        self.draft.set(draft);
        self.typed.set(draft);
    }

    /// Whether Claude's prompt row shows `text` as it was typed there: its echo, which a shell under
    /// the frame a dead Claude left would not give in that row (#761).
    pub fn composer_echoes(&self, text: &str) -> bool {
        let rows = self.terminal.screen_rows();
        let head: String = text.chars().take(16).collect();
        let shown =
            |row: &String| row.trim_start_matches('\u{276f}').trim_start().starts_with(&head);
        composer_row(&rows).is_some_and(|at| shown(&rows[at]))
    }

    /// Takes `text` out of Claude's prompt again, where that alone stands there. Whether it goes.
    pub fn takes_back(&self, text: &str) -> bool {
        let keys = takes_back(&self.terminal.screen_rows(), text);
        keys.map(|keys| self.terminal.input(keys.as_bytes())).is_some()
    }

    /// Whether the shell here has put up its prompt.
    pub fn has_prompt(&self) -> bool {
        self.terminal.prompt_at().is_some()
    }

    /// Whether the program here asked for pastes as such, which then arrive as text, never as keys.
    pub fn bracketed_paste(&self) -> bool {
        self.terminal.bracketed_paste()
    }

    /// Whether `text` lands here as one block: bracketed paste, or one line.
    pub fn takes_whole(&self, text: &str) -> bool {
        self.terminal.bracketed_paste() || !needs_multiline_paste_warning(text)
    }

    /// Pastes what [`Self::takes_whole`] said lands as one block, so nothing to ask.
    pub fn paste_whole(&self, text: &str) {
        self.note_typed(text.as_bytes());
        self.terminal.clear_selection();
        self.terminal.paste(text);
    }

    /// The text selected in this pane.
    pub fn selection_text(&self) -> Option<String> {
        self.terminal.selection_text()
    }

    /// Whether the screen shows Claude Code's composer, where a line typed for its agent lands.
    /// Pulse's word that Claude sits at its prompt is not enough: any program can print it (#510).
    // shortcut: output that draws a composer too passes; a session confirmed by the pane's own
    // start report would close that, once a forged composer is seen in the wild.
    pub fn shows_claude_composer(&self) -> bool {
        composer_row(&self.terminal.screen_rows()).is_some()
    }

    /// Whether Claude Code says under its composer that it goes on by itself once its limit is over.
    pub fn claude_goes_on_itself(&self) -> bool {
        let rows = self.terminal.screen_rows();
        let under = composer_row(&rows).map_or(&[][..], |at| &rows[at..]);
        under.iter().any(|row| row.contains("Continuing automatically"))
    }

    /// Whether the user writes to Claude Code here, so that Enter sends it: at its composer, in Bash
    /// mode and in a draft too tall for the screen as well.
    fn writes_to_claude(&self) -> bool {
        writes_to_claude(&self.terminal)
    }

    /// What was typed into the pane since the last call.
    #[cfg(test)]
    pub(crate) fn take_sent(&self) -> String {
        String::from_utf8(self.terminal.take_sent()).unwrap()
    }

    /// Switches the running Claude session to model `alias` (`switchModel`): `/model` typed into
    /// it, the only way there is, and Claude Code's "Switch model?" answered with its focused Yes
    /// if it asks within the window. Armed before the typing, so its question cannot come first.
    /// How it goes in is read off the screen (#286): `false` when nothing was typed.
    pub fn switch_model(&self, alias: &str) -> bool {
        let input = model_switch_input(&self.terminal.screen_rows());
        let Some(typed) = model_switch_sequence(alias, input) else {
            return false;
        };
        let mut question = ConfirmMatcher::default();
        let window = Duration::from_millis(MODEL_SWITCH_CONFIRM_WINDOW_MS);
        let watch = Box::new(move |text: &str| question.feed(text));
        self.terminal.answer_once(watch, MODEL_SWITCH_CONFIRM_ANSWER.as_bytes(), window);
        self.terminal.input(typed.as_bytes());
        true
    }

    /// Shows `bytes` as if the program had printed them.
    #[cfg(test)]
    pub(crate) fn feed_output(&self, bytes: &[u8]) {
        self.terminal.feed_output(bytes);
    }

    /// The program reports its own status (an OSC 7501's payload; none that reads: not a word) and
    /// sets the window's title.
    #[cfg(test)]
    pub(crate) fn hear(&mut self, report: &str, title: &str, cx: &mut Context<Self>) {
        self.feed_output(format!("\x1b]7501;{report}\x1b\\\x1b]0;{title}\x07").as_bytes());
        self.take_pulse(cx);
        self.take_title(cx);
    }

    /// The status of the agent in this pane, if one reported.
    pub fn pulse(&self) -> Option<&PulseInfo> {
        self.pulse.as_ref()
    }

    /// When that status came, in ms since the epoch (0: none yet).
    pub fn status_at(&self) -> u64 {
        self.status_at
    }

    /// How long `state` has held, in ms, when it is what the terminal's output last said: over an
    /// attach to a kept terminal too (#1185). 0 for any other: it began now.
    // shortcut: two states restart at an attach: Codex's, read from its title, which the terminal
    // does not know as one; and a program's after an agent that exited, whose line comes first.
    // Have the holder time what a pane shows if one is missed.
    pub fn held(&self, state: AgentState) -> u64 {
        self.since(state).map_or(0, |since| epoch_now_ms().saturating_sub(since))
    }

    /// When `state` began (ms since the epoch), where [`Self::held`] knows it.
    pub fn since(&self, state: AgentState) -> Option<u64> {
        let told = self.terminal.state_since().filter(|&(shown, _)| shown == state);
        told.map(|(_, since)| since)
    }

    /// When the last turn began of the agent whose status is `info`, as it came out of the terminal: on
    /// a busy computer that is read long after.
    pub fn turn_began(&self, info: &PulseInfo) -> Option<SystemTime> {
        let began = self.terminal.worked_since(info.agent == Agent::Codex)?;
        Some(SystemTime::UNIX_EPOCH + Duration::from_millis(began))
    }

    /// What the shell printed since the last batch about a status, each in turn. With Pulse off it
    /// is dropped. The Pulse lines come before a program's own status (OSC 7501,
    /// `trunkr_pulse::program`), so that an agent that reports itself wins. Claude Code does both, and
    /// what it says of itself tells of its questions first.
    fn take_pulse(&mut self, cx: &mut Context<Self>) {
        let (lines, own) = (self.terminal.take_pulse_lines(), self.terminal.take_program_status());
        let on = crate::pulse::enabled(cx);
        if on {
            let asked = own.as_ref().and_then(|own| self.asking.says(own, self.pulse.as_ref()));
            if let Some(info) = asked {
                self.set_status(info, cx);
            }
            for info in lines.iter().map(String::as_str).filter_map(parse_pulse_osc) {
                self.agent_says(info, cx);
            }
        }
        // That it quits is its last word: a status would take that back.
        let Some(own) = own else { return };
        self.leaves = own.key == Some(Key::Idle);
        if let Some(info) = program_status(own, self.pulse.as_ref()).filter(|_| on) {
            self.program_says(info, cx);
            self.watch_program(cx);
        }
    }

    /// Takes the status `info` an agent reports: a question of Claude Code's once it stands, and
    /// nothing else until it is answered (`trunkr_pulse::asking`).
    fn agent_says(&mut self, info: PulseInfo, cx: &mut Context<Self>) {
        let (now, terminal) = (cx.background_executor().now(), self.terminal.clone());
        let field = move || writes_to_claude(&terminal);
        if let Some(info) = self.asking.hears(info, self.pulse.as_ref(), now, field) {
            self.set_status(info, cx);
        }
    }

    /// After output, while a question of Claude Code's may be on the screen: whether it is, or is gone.
    fn look_asked(&mut self, cx: &mut Context<Self>) {
        if !self.asking.looks(self.pulse.as_ref()) || self.ask_look.asked() {
            return;
        }
        self.ask_look.running = true;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(ASK_LOOK).await;
                let again = view.update(cx, |view, cx| {
                    let (now, field) = (cx.background_executor().now(), view.writes_to_claude());
                    let info = view.asking.look(field, view.pulse.as_ref(), now);
                    if let Some(info) = info {
                        view.set_status(info, cx);
                    }
                    let more = view.ask_look.ended() && view.asking.looks(view.pulse.as_ref());
                    view.ask_look.running = more || view.asking.holds();
                    view.ask_look.running
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Takes what a program says of itself as the status. Claude Code says "idle" like this too,
    /// right after its hook left the start report: that stays news.
    fn program_says(&mut self, info: PulseInfo, cx: &mut Context<Self>) {
        let spoke_at = self.spoke_at;
        self.set_status(info, cx);
        self.spoke_at = spoke_at;
    }

    /// While a program's working or blocked status holds, a look at once and then every 2 s
    /// whether the shell runs a program (a child process): once one was seen and none is left, it
    /// ended and that status goes. Until a child is seen the status stays: the report may be the
    /// pane's own process's (a script PowerShell runs itself, `exec`, ssh without the relay, WSL's
    /// Linux side), whose end nothing tells; an SSH pane's ssh is always there. One look per 2 s
    /// however often the program reports. Limit: once a child was seen, a later report of the
    /// shell's own (a wrapper script's after its tool ended) goes at the next look.
    fn watch_program(&mut self, cx: &mut Context<Self>) {
        if self.program_watch || !program::running(self.pulse.as_ref()) {
            return;
        }
        let Some(pid) = self.terminal.pid() else { return };
        self.program_watch = true;
        cx.spawn(async move |view, cx| {
            let mut seen = false;
            while let Ok(at) = view.update(cx, |view, _| view.status_at) {
                // From before the report is too old.
                let told = Duration::from_millis(epoch_now_ms().saturating_sub(at));
                let since = lately(told);
                let busy = cx
                    .background_spawn(async move { trunkr_askpass::peer::has_children(pid, since) })
                    .await;
                let go_on = view.update(cx, |view, cx| {
                    let running = program::running(view.pulse.as_ref());
                    // A report that came during the look is weighed at the next one.
                    let fresh = view.status_at == at;
                    if fresh {
                        view.note_program(busy, cx);
                    }
                    let ended = seen && !busy && fresh;
                    if running && ended {
                        view.set_status(program::gone(), cx);
                        view.shell_is_back(cx);
                    }
                    view.program_watch = running && !ended;
                    view.program_watch
                });
                if !go_on.unwrap_or(false) {
                    break;
                }
                seen |= busy;
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
    }

    /// After output, while a program's last status is one of rest: whether that program is still
    /// there. The shell's prompt comes back once it ended, and nothing else says so.
    fn look_rested(&mut self, cx: &mut Context<Self>) {
        let rests = |info: &PulseInfo| {
            info.agent == Agent::Program
                && info.key != Some(Key::Idle)
                && !program::running(Some(info))
        };
        if self.left || !self.pulse.as_ref().is_some_and(rests) || self.rest_look.asked() {
            return;
        }
        let Some(pid) = self.terminal.pid() else { return };
        self.rest_look.running = true;
        cx.spawn(async move |view, cx| {
            loop {
                let since = Instant::now();
                cx.background_executor().timer(COMMAND_LOOK).await;
                let Ok(at) = view.update(cx, |view, _| view.status_at) else { return };
                let busy = cx
                    .background_spawn(async move { trunkr_askpass::peer::has_children(pid, since) })
                    .await;
                let again = view.update(cx, |view, cx| {
                    if view.status_at == at && view.pulse.as_ref().is_some_and(rests) {
                        view.note_program(busy, cx);
                        if !busy {
                            view.shell_is_back(cx);
                        }
                    }
                    view.rest_look.ended()
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// After output, while no agent has spoken here: whether one started and its hook left the start
    /// report. Claude Code draws its prompt while that hook still runs, and is silent from then on:
    /// on a busy computer the report comes long after the last output, so more looks follow, ever
    /// further apart.
    fn look_start(&mut self, cx: &mut Context<Self>) {
        if !self.wants_start_report() || self.start_look.asked() {
            return;
        }
        self.start_look.running = true;
        cx.spawn(async move |view, cx| {
            let mut quiet = 0u32;
            loop {
                cx.background_executor().timer(START_LOOK).await;
                let again = view.update(cx, |view, cx| {
                    quiet = if std::mem::take(&mut view.start_look.again) { 1 } else { quiet + 1 };
                    let wanted = view.wants_start_report();
                    if wanted && quiet.is_power_of_two() {
                        cx.emit(PaneEvent::MayHaveStarted);
                    }
                    view.start_look.running = wanted && quiet < START_LOOKS;
                    view.start_look.running
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The pane's start command started `agent`.
    pub fn started_with(&mut self, agent: Option<&'static AgentDef>) {
        self.by_line = agent;
    }

    /// The agent that runs in here, by its id in the catalog: the one that reports, else Codex by
    /// its title, else the one the pane was started with, else what the user typed to start one.
    fn agent(&self) -> Option<&'static str> {
        let reports = self.pulse.as_ref().filter(|info| info.agent != Agent::Program);
        if let Some(info) = reports.filter(|info| speaks(info)) {
            return Some(info.agent.name());
        }
        if self.codex {
            return Some(Agent::Codex.name());
        }
        // One that said its session ended was the start command's.
        let over = self.leaves || self.pulse.as_ref().is_some_and(|i| i.key == Some(Key::Idle));
        let by_line = self.by_line.filter(|_| reports.is_none() && !over);
        by_line.or_else(|| of_line(self.command.as_deref()?)).map(|def| def.id)
    }

    /// The status from the title the program set, when that changed (`trunkr_pulse::title`):
    /// Codex's, or that of the agent the pane was started with. After the Pulse lines of the same
    /// output: an agent that reports itself wins.
    fn take_title(&mut self, cx: &mut Context<Self>) {
        let title = self.terminal.title();
        let left = self.codex_titles.next(title.as_deref());
        let left = left.filter(|_| self.agent() == Some(Agent::Codex.name()));
        if crate::pulse::enabled(cx) {
            self.titled(title, cx);
        }
        match left {
            // Nobody sees the processes there, and tmux keeps Codex's own word of its end.
            Some(_) if self.on_server => cx.emit(PaneEvent::AgentLeft),
            Some(CodexLeft::Itself) => self.leaves = true,
            Some(CodexLeft::ForTheShell) | None => {}
        }
    }

    pub(crate) fn titled(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        if title == self.title {
            return;
        }
        // A mark before the same words makes them a topic. One that turns or goes says nothing new.
        let topic = title.as_deref().and_then(claude_topic);
        let words = title.as_deref().map(unmarked) != self.title.as_deref().map(unmarked);
        if words || topic.is_some() && topic != self.claude_topic() {
            cx.emit(PaneEvent::Topic);
        }
        if let Some(info) = self.asking.titled(title.as_deref(), self.pulse.as_ref()) {
            self.set_status(info, cx);
        }
        let spins = title.as_deref().is_some_and(spinner_title);
        // Codex, typed into the pane later, is none of them.
        let by_line = self.by_line.filter(|_| !spins && !self.codex);
        let rule = by_line.and_then(|def| match &def.state {
            StateFrom::Title(rule) => Some(rule),
            _ => None,
        });
        let pulse = self.pulse.as_ref();
        if let Some(info) = rule.and_then(|rule| rule_status(rule, title.as_deref(), pulse)) {
            self.title = title;
            self.set_status(info, cx);
            return self.watch_program(cx);
        }
        let info = title_status(title.as_deref(), self.pulse.as_ref());
        // A status that names no program: the title does.
        let unnamed = self.pulse.as_ref().filter(|info| info.agent == Agent::Program).cloned();
        let named = spins && !self.codex && (info.is_some() || unnamed.is_some());
        self.codex |= named;
        self.title = title;
        if let Some(info) = info {
            self.set_status(info, cx);
        } else if let Some(info) = unnamed.filter(|_| named) {
            // The same status, now known to be Codex's: the pane goes by that.
            cx.emit(PaneEvent::Status(Box::new(info)));
            cx.emit(PaneEvent::Command);
        }
    }

    /// What a Claude Code in this pane works on, by the title it gave the terminal. Where it reports
    /// itself (OSC 7501) that has no mark: it is no other program's while it is in a turn.
    pub fn claude_topic(&self) -> Option<&str> {
        let title = self.title.as_deref()?;
        let in_turn = |info: &PulseInfo| {
            info.agent == Agent::Claude && matches!(info.status, Status::Working | Status::Waiting)
        };
        let own = || {
            let says = self.asking.speaks() && self.pulse.as_ref().is_some_and(in_turn);
            (says && may_say_topic(title)).then(|| unmarked(title))
        };
        claude_topic(title).or_else(own)
    }

    /// The title without a mark, which may be another program's.
    pub fn other_title(&self) -> Option<&str> {
        let title = self.title.as_deref()?;
        (may_say_topic(title) && claude_topic(title).is_none()).then(|| unmarked(title))
    }

    /// Whether the title of a Claude Code in this pane may say what it works on.
    pub fn may_say_topic(&self) -> bool {
        self.title.as_deref().is_some_and(may_say_topic)
    }

    /// Whether the program in this pane is Codex by its title, whoever reports the status: since
    /// 0.166 Codex reports its own (OSC 7501), and that names no program.
    pub fn is_codex(&self) -> bool {
        self.codex
    }

    /// Takes `info` as the agent's status and tells the workspace.
    pub fn set_status(&mut self, info: PulseInfo, cx: &mut Context<Self>) {
        // Another agent speaks, or what spoke is gone.
        let other = !matches!(info.agent, Agent::Program | Agent::Codex);
        self.codex &= !other && info.key != Some(Key::Idle);
        (self.leaves, self.left) = (false, false);
        self.busy.set(info.key != Some(Key::Idle));
        self.pulse = Some(info.clone());
        self.status_at = epoch_now_ms();
        self.spoke_at = self.status_at;
        cx.emit(PaneEvent::Status(Box::new(info)));
    }

    /// The agent here ended and the shell is back: neither the title nor a status names it any more.
    /// What it finished stays to be seen, as a program's does.
    pub fn agent_ended(&mut self, cx: &mut Context<Self>) {
        self.by_line = None;
        self.asking.forget();
        (self.codex, self.ran_on, self.leaves) = (false, false, false);
        match self.pulse.as_mut() {
            Some(info) if info.status == Status::Done => {
                info.agent = Agent::Program;
                cx.notify();
            }
            // A program's error report, or the shell's own end: neither names an agent.
            Some(info) if info.status == Status::Exited => cx.notify(),
            Some(_) => self.set_status(program::gone(), cx),
            None => cx.notify(),
        }
        self.busy.set(false);
        self.shell_is_back(cx);
    }

    /// Who said the status is gone, and the shell runs nothing: what it runs from now on names the
    /// pane, is told once it took long, and is no agent.
    fn shell_is_back(&mut self, cx: &mut Context<Self>) {
        self.left = true;
        self.command_look.seen = None;
        if self.command.take().is_some() {
            cx.emit(PaneEvent::Command);
        }
        self.look_command(cx);
    }

    /// Whether who said [`Self::pulse`] is gone.
    pub fn has_left(&self) -> bool {
        self.left
    }

    /// Whether this pane could take its agent's start report: none of its agents has said anything,
    /// the last one's session ended, or another agent than Claude spoke last.
    pub fn wants_start_report(&self) -> bool {
        open_for_start(self.pulse.as_ref()) && !self.asking.holds()
    }

    /// The start report the hook left for this pane (written at `at`, ms since the epoch, with
    /// `state` as the hook wrote it), taken as the status when it is news (`takeAgentStart`).
    pub fn take_start_report(&mut self, at: u64, state: &str, cx: &mut Context<Self>) {
        if !crate::pulse::enabled(cx) || self.asking.holds() {
            return;
        }
        let Some(info) = start_info(state) else { return };
        if is_new_start(at, self.pulse.as_ref(), self.started, self.spoke_at) {
            self.set_status(info, cx);
        }
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Only the pane with the keyboard blinks, in a window in front, and only while no program
    /// asked for a steady cursor.
    fn blinks(&self, window: &Window) -> bool {
        self.has_keyboard(window) && self.terminal.cursor_blinks()
    }

    /// The pane has the keyboard, in a window in front.
    fn has_keyboard(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && window.is_window_active()
    }

    /// [`Self::blinks`] in the window the pane was drawn in last, which `window` (gpui's pick
    /// for its tasks) need not be.
    fn blinks_where_drawn(&self, window: &Window, cx: &mut App) -> bool {
        self.where_drawn(window, cx, Self::blinks)
    }

    /// `ask` of the window the pane was drawn in last, else of `window`.
    fn where_drawn(&self, window: &Window, cx: &mut App, ask: fn(&Self, &Window) -> bool) -> bool {
        match self.drawn_in.filter(|&w| w != window.window_handle()) {
            Some(drawn) => drawn.update(cx, |_, window, _| ask(self, window)).unwrap_or(false),
            None => ask(self, window),
        }
    }

    fn restart_blink(&self) {
        let mut b = self.blink.get();
        b.restarted = std::time::Instant::now();
        self.blink.set(b);
    }

    /// Keeps `lines` of history from now on (`settings.scrollback`, changed in Settings).
    pub fn set_scrollback(&self, lines: usize) {
        self.terminal.set_scrollback(lines);
    }

    /// The cursor looks like this where the program asks for no other.
    pub fn set_cursor(&self, look: CursorLook) {
        self.terminal.set_cursor(look);
    }

    /// Draws in the terminals' font as it is set now; the grid and the shell follow.
    pub fn follow_font(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fonts = Rc::new(Fonts::now());
        self.cell = cell_size(self.font_size, window.text_system());
        cx.notify();
    }

    /// Draws in `size` points from the next frame on; the grid and the shell follow.
    pub fn set_font_size(&mut self, size: f32, window: &mut Window, cx: &mut Context<Self>) {
        if size == self.font_size {
            return;
        }
        self.font_size = size;
        self.cell = cell_size(size, window.text_system());
        self.in_chat(window, cx, |chat, _, cx| chat.set_font_size(size, cx));
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::Looked);
        // Keys typed into the find bar are its own.
        if self.find.as_ref().is_some_and(|f| f.field.focus_handle(cx).contains_focused(window, cx))
        {
            return;
        }
        self.restart_blink();
        let keystroke = &event.keystroke;
        // A key held down since before the pane had the keyboard types nothing here: the Enter that
        // went to the pane in Ctrl+K would answer what its agent asks.
        let held = event.is_held || trunkr_ui::key_held(cx);
        if !held {
            self.pressed = Some(keystroke.key.clone());
        } else if self.pressed.as_ref() != Some(&keystroke.key) {
            return cx.stop_propagation();
        }
        // Zoom is no binding: the printed key with the app modifier.
        let primary = if cfg!(target_os = "macos") {
            keystroke.modifiers.platform
        } else {
            keystroke.modifiers.control
        };
        let printed = keystroke.key_char.as_deref().unwrap_or(&keystroke.key);
        // AltGr comes as Ctrl+Alt on Windows: AltGr+0 types `}`, it does not reset the zoom.
        let zoom = (!event.prefer_character_input).then(|| {
            zoom_intent(printed, primary).or_else(|| zoom_intent(&keystroke.key, primary))
        });
        if let Some(intent) = zoom.flatten() {
            cx.emit(PaneEvent::Zoom(intent));
            cx.stop_propagation();
            return;
        }
        let key = input::Key {
            name: &keystroke.key,
            typed: keystroke.key_char.as_deref(),
            ctrl: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
            platform: keystroke.modifiers.platform,
            layout_char: event.prefer_character_input,
            mac: cfg!(target_os = "macos"),
        };
        // Alt+F4 is the window's (it asks before quitting), not the shell's.
        if cfg!(windows) && key.alt && !key.ctrl && key.name.eq_ignore_ascii_case("f4") {
            return;
        }
        if let Some(back) = input::scrollback_page(&key, self.terminal.alt_screen()) {
            self.terminal.scroll_page(back);
            cx.stop_propagation();
            self.scrolled(cx);
            return;
        }
        if self.ends_key(&key, cx) {
            return cx.stop_propagation();
        }
        // Ctrl+C over a selection copies it, and it goes: the next one is the program's again. macOS
        // copies with Cmd+C.
        let copies = key.ctrl && !(key.alt || key.shift || key.platform || key.mac);
        if copies && !held && key.name.eq_ignore_ascii_case("c") && self.copy_selection(cx) {
            self.terminal.clear_selection();
            // Held down it is still the same press, and none that ends the program.
            self.pressed = None;
            cx.notify();
            return cx.stop_propagation();
        }
        // What the layout simply types comes as text instead (`replace_text_in_range`): the
        // system composes dead keys and runs the IME on that path. A held key repeats here, as
        // typed: macOS would turn holding it into its accent picker.
        let (app_cursor, keyboard) = (self.terminal.app_cursor(), self.terminal.keyboard_flags());
        if !held && input::types_text_for(&key, app_cursor, keyboard) {
            return;
        }
        // In an agent's prompt Shift+Enter breaks the line instead of sending it half-written. One
        // that turned the Kitty keyboard protocol on hears the key itself.
        let line_break = (keyboard & input::KITTY_DISAMBIGUATE == 0)
            .then(|| input::line_break(&key, self.agent(), || self.writes_to_claude()))
            .flatten();
        let sent = line_break.or_else(|| input::encode_for(&key, app_cursor, keyboard));
        if let Some(sent) = sent {
            // Under that protocol (#1153) Ctrl+C and Esc go out as `CSI … u`: what they mean here
            // is read from their plain bytes. An Enter with a modifier is none that sends a prompt.
            let plain = (keyboard != 0).then(|| input::encode(&key, app_cursor)).flatten();
            let bytes = plain.filter(|plain| plain != b"\r").unwrap_or_else(|| sent.clone());
            // The screen says whether it answers a dialog, not Pulse: its word of one comes a moment
            // later (#778).
            let prompted = bytes == b"\r" && self.writes_to_claude();
            self.note_typed(&bytes);
            // Typing goes on: what was marked is let go, so that Ctrl+C is the program's again.
            self.terminal.clear_selection();
            self.terminal.input(&sent);
            cx.notify();
            // Only a key that reaches the program makes the pane the user's (#860).
            cx.emit(PaneEvent::Typed);
            if prompted {
                cx.emit(PaneEvent::Prompted);
            }
            cx.stop_propagation();
            // Esc, and Claude Code's Ctrl+C, end a turn without any hook to report it (#1355). Of
            // a question Claude Code may say itself whether it did.
            let after = status_after_key(&bytes, self.pulse.as_ref());
            if let Some(after) = after.filter(|_| !self.asking.tells_the_end()) {
                self.asking.forget();
                self.set_status(after, cx);
            }
        }
    }

    /// The process of the pane's shell, or of its chat's agent: what the agent runs is below it.
    pub fn program_pid(&self, cx: &App) -> Option<u32> {
        match self.chat() {
            Some(chat) => chat.read(cx).process(),
            None => self.terminal.pid(),
        }
    }

    /// Stops its agent's turn, as the user's Esc does ([`status_after_key`]), or its chat's Stop.
    pub fn stop_turn(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat().cloned() {
            return chat.update(cx, |chat, cx| chat.stop(cx));
        }
        let key = input::Key {
            name: "escape",
            typed: None,
            ctrl: false,
            alt: false,
            shift: false,
            platform: false,
            layout_char: false,
            mac: cfg!(target_os = "macos"),
        };
        let (app_cursor, keyboard) = (self.terminal.app_cursor(), self.terminal.keyboard_flags());
        if let Some(sent) = input::encode_for(&key, app_cursor, keyboard) {
            self.terminal.input(&sent);
        }
        if let Some(after) = status_after_key(b"\x1b", self.pulse.as_ref()) {
            self.asking.forget();
            self.set_status(after, cx);
        }
    }

    /// The cell under `position`, and whether the pointer is on its right half.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, bool) {
        let placement = self.placement.get();
        let at = position - placement.origin;
        cell_at(
            f32::from(at.x),
            f32::from(at.y),
            f32::from(self.cell.width),
            f32::from(self.cell.height),
            placement.grid,
        )
    }

    /// Sends a mouse event at `position` to the program; whether its mode wanted it.
    fn report(
        &self,
        position: Point<Pixels>,
        button: Button,
        action: Action,
        modifiers: &gpui::Modifiers,
    ) -> bool {
        let (col, row, _) = self.cell_at(position);
        self.terminal.report_mouse(Report {
            col,
            row,
            button,
            action,
            shift: modifiers.shift,
            alt: modifiers.alt,
            ctrl: modifiers.control,
        })
    }

    /// Whether a click goes to the program rather than the terminal: it asked for the mouse and the
    /// click is not forced local.
    fn program_has_mouse(&self, modifiers: &gpui::Modifiers) -> bool {
        self.terminal.mouse_tracking() != Tracking::None && !forces_local(modifiers)
    }

    /// A press of any button: to the program when it has the mouse; else the left button selects
    /// and the right one opens the menu, or pastes where the user wants that.
    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.emit(PaneEvent::Focused);
        // The second press of a double-click: the path is being selected, not opened.
        self.path_open = None;
        self.press_local = !self.program_has_mouse(&event.modifiers);
        if event.button == MouseButton::Left {
            self.link_down = self.link.as_ref().map(|l| l.target.clone());
        }
        let Some(button) = report_button(event.button) else { return };
        let right = (button == Button::Right).then(|| {
            let pastes = crate::config::setting(cx, menu::RIGHT_CLICK_PASTES, false);
            // The menu is always at hand: with Shift, as Settings says, and with the key that keeps
            // a click from the program.
            let menu = !pastes || event.modifiers.shift || forces_local(&event.modifiers);
            if menu { RightClick::Menu } else { RightClick::Pastes }
        });
        let agent = self.agent().is_some();
        if press_goes_to_program(!self.press_local, right, agent, || self.paste_target()) {
            if self.report(event.position, button, Action::Down, &event.modifiers) {
                self.reported = Some(button);
            }
            return;
        }
        match button {
            Button::Left => {
                // A drag whose release never came here (let go over another app) ends now.
                self.end_drag();
                let (col, row, right_half) = self.cell_at(event.position);
                self.terminal.select_start(col, row, right_half, event.click_count);
                self.selecting = true;
                cx.notify();
            }
            Button::Right if right == Some(RightClick::Pastes) => self.paste(&Paste, window, cx),
            Button::Right => self.open_menu(event.position, window, cx),
            _ => {}
        }
    }

    /// Looks for a link under `at` (xterm's linkifier: it works whoever has the mouse).
    /// Whether that changed what is underlined.
    fn hover_link(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let link = self.link_under(at, cx);
        let changed = link != self.link;
        self.link = link;
        changed
    }

    /// No link is underlined until the pointer moves again.
    fn drop_link(&mut self, cx: &mut Context<Self>) {
        self.last_link = None;
        if self.link.take().is_some() {
            cx.notify();
        }
    }

    /// The link under `at`: a web link, else a printed path that is a file of the pane's
    /// workspace. The disk is asked off the UI thread ([`Self::look_up_paths`]: a share that
    /// hangs must not freeze the window), so a path is no link until its first answer came; an
    /// answer past [`PATH_ANSWER_TTL`] still links while it is asked again. The same line under
    /// the pointer, for the same folders, keeps the last link.
    fn link_under(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) -> Option<Link> {
        let (col, row, _) = self.cell_at(at);
        let line = self.terminal.line_at(col, row)?;
        let context = self.paths.as_ref().and_then(|source| source(cx));
        if let Some((last, last_context, link)) = &self.last_link
            && *last == line
            && *last_context == context
        {
            return link.clone();
        }
        let mut unknown = Vec::new();
        let link = match &context {
            None => line.link(None),
            Some(context) => {
                let answers = &mut self.path_answers;
                let mut files = |raw: &str| {
                    let (found, fresh) = answers.known(context, raw).unwrap_or((None, false));
                    if !fresh {
                        unknown.push(raw.to_owned());
                    }
                    found
                };
                line.link(Some(&mut files))
            }
        };
        if let Some(context) = &context
            && !unknown.is_empty()
        {
            self.look_up_paths(context.clone(), unknown, cx);
        }
        self.last_link = Some((line, context, link.clone()));
        link
    }

    /// Asks the disk whether printed paths are files of `context`, on the background executor and
    /// one lookup at a time; the answer looks under the pointer again, which asks for whatever is
    /// still unknown then.
    fn look_up_paths(&mut self, context: PathContext, raws: Vec<String>, cx: &mut Context<Self>) {
        if self.path_lookup.is_some() {
            return;
        }
        let asked = context.clone();
        // What was printed before a folder got another name still leads to its files.
        let moves = crate::folder_move::past(cx).seen_from(&asked.root.to_string_lossy());
        let look = async move { links::look_up(&asked, &moves, raws) };
        let answers = cx.background_executor().spawn(look);
        self.path_lookup = Some(cx.spawn(async move |view, cx| {
            let answers = answers.await;
            let _ = view.update(cx, |view, cx| {
                view.path_lookup = None;
                view.path_answers.learn(&context, answers);
                // The line under the pointer was linked without these answers.
                view.last_link = None;
                if let Some(at) = view.pointer
                    && view.hover_link(at, cx)
                {
                    cx.notify();
                }
            });
        }));
    }

    fn hover(&mut self, inside: &bool, _: &mut Window, cx: &mut Context<Self>) {
        if !*inside {
            self.pointer = None;
            if self.link.take().is_some() {
                cx.notify();
            }
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer = Some(event.position);
        if event.pressed_button.is_none() && self.hover_link(event.position, cx) {
            cx.notify();
        }
        if self.selecting {
            self.drag_to(event.position, event.pressed_button, window, cx);
            return;
        }
        let held = event.pressed_button.and_then(report_button);
        match held {
            // A drag goes to the program that got the press (DECSET 1002/1003).
            Some(button) if self.reported == Some(button) => {
                self.report(event.position, button, Action::Move, &event.modifiers);
            }
            Some(_) => {}
            // A plain move, for a program that asked for every one (DECSET 1003).
            None => {
                self.report(event.position, Button::None, Action::Move, &event.modifiers);
            }
        }
    }

    /// The pointer at `at` while a selection is dragged, inside the pane or anywhere in the window
    /// (#893): the selection follows it, clamped to the grid, and while it is above or below the
    /// pane the view scrolls every [`DRAG_SCROLL_MS`].
    fn drag_to(
        &mut self,
        at: Point<Pixels>,
        pressed: Option<MouseButton>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting {
            return;
        }
        if pressed != Some(MouseButton::Left) {
            // The button came up where this pane never heard of it.
            self.end_drag();
            return;
        }
        self.drag_at = Some(at);
        self.select_at_drag();
        if self.drag_lines() == 0 {
            self.drag_scroll = None;
        } else if self.drag_scroll.is_none() {
            self.drag_scroll = Some(cx.spawn_in(window, async move |view, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(DRAG_SCROLL_MS)).await;
                    let more = view
                        .update_in(cx, |view, window, cx| view.drag_step(window, cx))
                        .unwrap_or(false);
                    if !more {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    /// One scroll step of a drag past an edge; `false` once there is nothing more to scroll for.
    /// A window in the back stops it: the release may land in another app, and the view must not
    /// scroll on by itself (the pane's blur, a frame later, ends the drag).
    fn drag_step(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let lines = self.drag_lines();
        if !self.selecting || lines == 0 || !window.is_window_active() {
            self.drag_scroll = None;
            return false;
        }
        let before = self.terminal.display_offset();
        self.terminal.scroll(lines);
        // At the oldest or newest line already: nothing to draw again.
        if self.terminal.display_offset() != before {
            self.select_at_drag();
            self.scrolled(cx);
        }
        true
    }

    /// The selection's end at the pointer's cell, the grid's nearest one when it is outside.
    fn select_at_drag(&self) {
        if let Some(at) = self.drag_at {
            let (col, row, right_half) = self.cell_at(at);
            self.terminal.select_to(col, row, right_half);
        }
    }

    /// The lines the pointer's place asks a drag step to scroll: none while it is level with the
    /// grid's rows (the pane's padding above and below them is the edge already), and none on the
    /// alternate screen, which has no scrollback (its wheel turns into keys for the program).
    fn drag_lines(&self) -> i32 {
        let Some(at) = self.drag_at else { return 0 };
        if self.terminal.alt_screen() {
            return 0;
        }
        let placement = self.placement.get();
        let height = f32::from(self.cell.height) * f32::from(placement.grid.1.max(1));
        let y = f32::from(at.y - placement.origin.y);
        drag_scroll_lines(y, height, f32::from(self.cell.height))
    }

    fn end_drag(&mut self) {
        self.selecting = false;
        self.drag_at = None;
        self.drag_scroll = None;
    }

    /// Also called when the button comes up outside the pane: a drag-selection ends wherever it
    /// is let go, and the program hears the release of a press it got.
    fn release(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A link opens on a release over the link the press was on (xterm's linkifier).
        if event.button == MouseButton::Left
            && let Some(target) = self.link_down.take()
            && let Some(link) = self.link_under(event.position, cx).filter(|l| l.target == target)
        {
            self.click_link(link, event, window, cx);
        }
        let button = report_button(event.button);
        if button.is_some() && self.reported == button {
            self.reported = None;
            if let Some(button) = button {
                self.report(event.position, button, Action::Up, &event.modifiers);
            }
            return;
        }
        if event.button != MouseButton::Left || !self.selecting {
            return;
        }
        self.end_drag();
        // Copy on select: with `autoCopyPaste`, and on the alternate screen only while no program
        // has the mouse.
        let copies = crate::config::setting(cx, "autoCopyPaste", true)
            && (!self.terminal.alt_screen() || self.terminal.mouse_tracking() == Tracking::None);
        if copies {
            self.copy_selection(cx);
        }
    }

    /// A click on a link, a web link or a printed path: opens it unless the click went to a
    /// program, made a selection or is part of a double-click, which copies it (#892: web links
    /// too). The open waits out [`PATH_OPEN_DELAY_MS`] for that, and a press meanwhile drops it.
    fn click_link(
        &mut self,
        link: Link,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.terminal.selection_text().is_some_and(|s| !s.is_empty());
        let clicks = event.click_count as u32;
        if !should_open_path_click(0, clicks, self.press_local, selected) {
            return;
        }
        let word = self.word_of(&link).unwrap_or(Bounds::new(event.position, Default::default()));
        let other = event.modifiers.secondary();
        let Link { target, label, .. } = link;
        let workspace = match &target {
            Target::Url(_) | Target::Outside(_) => None,
            Target::File { .. } => {
                let Some(context) = self.paths.as_ref().and_then(|source| source(cx)) else {
                    return;
                };
                Some(context.workspace)
            }
        };
        self.path_open = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(Duration::from_millis(PATH_OPEN_DELAY_MS)).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.path_open = None;
                if view.terminal.selection_text().is_some_and(|s| !s.is_empty()) {
                    return;
                }
                match (target, workspace) {
                    (Target::Url(url), _) => {
                        view.follow_link(&url, label.as_deref(), other, word, window, cx)
                    }
                    (Target::File { rel, line, col }, Some(workspace)) => {
                        cx.emit(PaneEvent::OpenPath { workspace, rel, line, col })
                    }
                    (Target::File { .. }, None) => {}
                    (Target::Outside(path), _) => view.show_outside(&path, cx),
                }
            });
        }));
    }

    /// Where the first row of `link` lies in the window.
    fn word_of(&self, link: &Link) -> Option<Bounds<Pixels>> {
        let &(row, first, last) = link.spans.first()?;
        let at = point(self.cell.width * first as f32, self.cell.height * row as f32);
        let word = size(self.cell.width * (last + 1 - first) as f32, self.cell.height);
        Some(Bounds::new(self.placement.get().origin + at, word))
    }

    /// The hover hint over a link ([`link_hint_text`]), on its first row.
    /// `pad`: the pane's padding, where its cells start.
    fn link_hint(&self, pad: Pixels) -> Option<gpui::AnyElement> {
        let link = self.link.as_ref()?;
        let &(row, first, last) = link.spans.first()?;
        let plain = self.terminal.mouse_tracking() == Tracking::None;
        let hint = link_hint_text(&link.target, plain);
        let cell = self.cell;
        let spot = div().w(cell.width * (last + 1 - first) as f32).h(cell.height);
        let tip = Tip::new("link-hint", hint, spot);
        let at = div()
            .absolute()
            .left(pad + cell.width * first as f32)
            .top(pad + cell.height * row as f32)
            .child(tip);
        Some(at.into_any_element())
    }

    /// The colours the pane draws its terminal in.
    #[cfg(test)]
    pub fn theme(&self) -> Theme {
        self.terminal.theme()
    }

    /// Recolours the pane, and its shell's answers to a program's colour questions.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.terminal.set_theme(theme);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    fn simulate_mouse(&mut self, a: &SimulateMouse, window: &mut Window, cx: &mut Context<Self>) {
        let placement = self.placement.get();
        let position = placement.origin
            + point(
                self.cell.width * (a.col as f32 + 0.5),
                self.cell.height * (a.row as f32 + 0.5),
            );
        let button = match a.button.as_deref() {
            Some("right") => MouseButton::Right,
            Some("middle") => MouseButton::Middle,
            _ => MouseButton::Left,
        };
        let modifiers = gpui::Modifiers { shift: a.shift, ..Default::default() };
        match a.kind.as_str() {
            "down" => {
                let e = MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                };
                self.press(&e, window, cx);
            }
            "up" => {
                let e = MouseUpEvent { button, position, modifiers, click_count: 1 };
                self.release(&e, window, cx);
            }
            "move" => {
                let e = MouseMoveEvent { position, pressed_button: Some(button), modifiers };
                self.mouse_move(&e, window, cx);
            }
            "hover" => {
                let e = MouseMoveEvent { position, pressed_button: None, modifiers };
                self.mouse_move(&e, window, cx);
            }
            wheel => {
                let y = if wheel == "wheel-up" { 3.0 } else { -3.0 };
                let e = ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Lines(point(0.0, y)),
                    modifiers,
                    touch_phase: gpui::TouchPhase::Moved,
                };
                self.scroll(&e, window, cx);
            }
        }
    }

    #[cfg(debug_assertions)]
    fn simulate_paste(&mut self, a: &SimulatePaste, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_text(a.text.clone(), window, cx);
    }

    /// A program wrote `text` to the clipboard (OSC 52), the last write of a batch of output (the
    /// earlier ones would be overwritten at once). Only the pane with the keyboard, in a window in
    /// front, may write it (#499): output in a pane the user is not at (`cat` of a log, a hostile
    /// host) would choose what their next paste runs. Its header says that it was, never what.
    fn program_copied(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.where_drawn(window, cx, Self::has_keyboard) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(PaneEvent::Hint { text: "Copied".into(), refused: false });
        }
    }

    /// Ctrl+F: the find bar, its text selected; a text already there is searched again.
    pub fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_chat(window, cx, |chat, window, cx| chat.open_rail(None, window, cx)) {
            return;
        }
        if self.find.is_none() {
            let field = cx.new(|cx| {
                let opts = TextFieldOptions {
                    size: UiSize::Compact,
                    placeholder: "Find\u{2026}".into(),
                    ..TextFieldOptions::default()
                };
                TextField::new(opts, cx).look(FieldLook::Find)
            });
            let typed = cx.subscribe_in(&field, window, |this, field, event, _, cx| {
                let text = field.read(cx).text(cx).to_string();
                match event {
                    // Live; only a real change (Enter also reaches the field as a character the
                    // single line drops, reported as a change).
                    TextFieldEvent::Changed => {
                        if this.find.as_ref().is_some_and(|f| f.searched != text) {
                            this.find_step(&text, false, cx)
                        }
                    }
                    TextFieldEvent::Submit => this.find_step(&text, false, cx),
                }
            });
            // Left empty, the bar goes when the terminal has the keys again (its focus listener),
            // or when nothing has them. What else took them (the picker, a dialog) keeps them, and
            // the bar waits for them to come back (#892).
            let blurred = cx.on_blur(&field.focus_handle(cx), window, |this, window, cx| {
                let empty =
                    this.find.as_ref().is_some_and(|f| f.field.read(cx).text(cx).is_empty());
                if empty && window.focused(cx).is_none() {
                    this.close_find(window, cx);
                }
            });
            self.find = Some(FindBar {
                field,
                searched: String::new(),
                count: (None, 0),
                _subscriptions: vec![typed, blurred],
            });
        }
        let Some(bar) = &self.find else { return };
        let field = bar.field.clone();
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |f, cx| f.select_all(cx));
        let text = field.read(cx).text(cx).to_string();
        if !text.is_empty() {
            self.find_step(&text, false, cx);
        }
        cx.notify();
    }

    /// One search: the next (or previous) match of `text`. The same text as last time goes on
    /// from its match; a changed text starts at it (xterm's `cachedSearchTerm`).
    fn find_step(&mut self, text: &str, backwards: bool, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else { return };
        let same = bar.searched == text;
        bar.count = self.terminal.search(text, backwards, same);
        bar.searched = text.to_owned();
        cx.notify();
    }

    /// Enter is the field's (next); Shift+Enter goes back, Esc closes.
    fn find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if k.key == "escape" {
            cx.stop_propagation();
            self.close_find(window, cx);
        } else if k.key == "enter" && k.modifiers.shift {
            cx.stop_propagation();
            if let Some(bar) = &self.find {
                let text = bar.field.read(cx).text(cx).to_string();
                self.find_step(&text, true, cx);
            }
        }
    }

    /// The bar goes, its marks and found match with it; the keyboard back to the terminal.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_find(cx);
        window.focus(&self.focus, cx);
    }

    /// The bar goes without taking the focus anywhere (another pane is taking it).
    pub fn drop_find(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat().cloned() {
            chat.update(cx, |chat, cx| chat.drop_rail(cx));
        }
        if self.find.take().is_some() {
            self.terminal.end_search();
            cx.notify();
        }
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let bar = self.find.as_ref()?;
        let t = *trunkr_ui::chrome(cx);
        // Never past the pane's left edge: the field gives way, and in a small pane the arrows go.
        let measured = self.placement.get().width;
        let pane = measured + px(2.0 * crate::theme::frame(cx).pad);
        let wide = measured == px(0.0) || pane >= px(300.0);
        let this = cx.weak_entity();
        let pressed = move |press, window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                let Some(field) = this.find.as_ref().map(|bar| bar.field.clone()) else { return };
                if press == FindPress::Close {
                    return this.close_find(window, cx);
                }
                // The keyboard stays in the field.
                window.focus(&field.focus_handle(cx), cx);
                let text = field.read(cx).text(cx).to_string();
                this.find_step(&text, press == FindPress::Previous, cx);
            });
        };
        let field = bar.field.clone();
        let bar_ui = find_bar(Over::Terminal, field, &bar.searched, bar.count, wide, &t, pressed)
            .debug_selector(|| "find-bar".into())
            .absolute()
            .top(px(tokens::SPACE_SM))
            .right(px(tokens::SPACE_LG))
            .when(measured > px(0.0), |d| d.max_w((pane - px(28.0)).max(px(0.0))))
            .on_key_down(cx.listener(Self::find_key));
        // It fades in when it opens.
        Some(trunkr_ui::motion::fade_in(bar_ui, "find-in", cx))
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
    }

    /// The selection to the clipboard, which the pane's header confirms. One of nothing but blanks,
    /// as a drag over an empty part leaves it, keeps what is there. Not gated on `autoCopyPaste`:
    /// a key or the menu is an explicit copy. Whether there was something to copy.
    fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        let text = self.terminal.selection_text().filter(|text| !text.trim().is_empty());
        let Some(text) = text else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(PaneEvent::Hint { text: "Copied".into(), refused: false });
        true
    }

    /// The paste of the keys and the menu: the clipboard's text, or, when it has none, the paths of
    /// the files copied there, as if they were dropped here, or its image saved as a file and
    /// pasted as that file's path (`file_paste`).
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        if let Some(text) = item.as_ref().and_then(file_paste::clipboard_text) {
            return self.paste_text(text, window, cx);
        }
        match item.as_ref().and_then(file_paste::clipboard_files) {
            Some(files) => self.drop_paths(&files, window, cx),
            None => self.paste_image(item, window, cx),
        }
    }

    /// Every paste goes through here: text that would send several lines, or holds a control key
    /// while bracketed paste is off, asks first (`warnMultilinePaste`); "Always paste" pastes and
    /// stops asking for good.
    pub fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() || self.in_chat(window, cx, |chat, _, cx| chat.insert(&text, cx)) {
            return;
        }
        let asks = crate::config::setting(cx, "warnMultilinePaste", true);
        self.paste_asking(text, asks, window, cx);
    }

    /// Pastes what an agent wrote: without its control keys, and where a line break would be an
    /// Enter it asks whatever the user chose for their own pastes.
    pub fn paste_agents(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = trunkr_core::paste::without_controls(text);
        let text = text.trim_end().to_owned();
        if !text.is_empty() {
            let asks = !self.terminal.bracketed_paste();
            self.paste_asking(text, asks, window, cx);
        }
    }

    fn paste_asking(
        &mut self,
        text: String,
        asks: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Inside bracketed paste control keys arrive as pasted text (ESC and ^C taken out).
        let controls = !self.terminal.bracketed_paste() && has_paste_controls(&text);
        if !(asks && (controls || needs_multiline_paste_warning(&text))) {
            // Input from the user as much as a key: a pane an agent started is theirs now
            // (#439). Only once it is sent: a paste cancelled at the question takes nothing (#892).
            cx.emit(PaneEvent::Typed);
            self.note_typed(text.as_bytes());
            self.terminal.clear_selection();
            self.terminal.paste(&text);
            return;
        }
        let pane = cx.entity().downgrade();
        let shown = text.clone();
        confirm_multiline_paste(window, cx, &shown, controls, move |answer, _, cx| {
            if answer == Answer::Cancel {
                return;
            }
            if answer == Answer::Always {
                crate::config::set_setting(cx, "warnMultilinePaste", serde_json::json!(false));
            }
            let _ = pane.update(cx, |this, cx| {
                this.note_typed(text.as_bytes());
                this.terminal.clear_selection();
                this.terminal.paste(&text);
                // Again once written: an SSH login's guard knows only now what it was (#556).
                cx.emit(PaneEvent::Typed);
            });
        });
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = match event.delta {
            // gpui has already applied the system's lines-per-notch setting.
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / f32::from(self.cell.height),
        } + self.scroll_rest;
        // One screen at most: Windows reports its "one screen at a time" wheel setting as about
        // u32::MAX lines, which the Page keys below would send one per five rows.
        let screen = f32::from(self.placement.get().grid.1.max(1));
        let lines = lines.clamp(-screen, screen);
        // `settings.fullscreenWheel` "page": a full-screen program that did not take the mouse gets
        // Page Up/Down, one per five rows; Shift is left alone.
        let page = crate::config::setting_value(cx, "fullscreenWheel").and_then(|v| v.as_str());
        if page == Some("page")
            && self.terminal.alt_screen()
            && self.terminal.mouse_tracking() == Tracking::None
            && !event.modifiers.shift
        {
            let keys = (lines / 5.0).trunc();
            self.scroll_rest = lines - keys * 5.0;
            let key: &[u8] = if keys > 0.0 { b"\x1b[5~" } else { b"\x1b[6~" };
            for _ in 0..keys.abs() as usize {
                self.terminal.input(key);
            }
            return;
        }
        let whole = lines.trunc();
        self.scroll_rest = lines - whole;
        if whole == 0.0 {
            return;
        }
        if self.terminal.mouse_tracking() != Tracking::None {
            // One report per turn of the wheel, however many lines; Shift turns it into nothing
            // (xterm's `consumeWheelEvent`).
            if !event.modifiers.shift {
                let button = if whole > 0.0 { Button::WheelUp } else { Button::WheelDown };
                self.report(event.position, button, Action::Down, &event.modifiers);
            }
            return;
        }
        self.terminal.scroll(whole as i32);
        self.scrolled(cx);
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn_in = Some(window.window_handle());
        self.on_screen.set(true);
        if let Some(chat) = self.chat() {
            let inside = trunkr_ui::inner_rpx(CORNER);
            let chat = div().size_full().overflow_hidden().rounded(inside).child(chat.clone());
            return chat.into_any_element();
        }
        let thumb = self.render_thumb(window, cx);
        let terminal = self.terminal.clone();
        let placement = self.placement.clone();
        let view = cx.entity().downgrade();
        let fonts = self.fonts.clone();
        let cell = self.cell;
        let font_size = px(self.font_size);
        // A window in the back draws the cursor hollow, as xterm does on blur.
        let focused = self.focus.is_focused(window) && window.is_window_active();
        let blinks = self.blinks(window);
        let blink = self.blink.clone();
        let blink_paint = self.blink.clone();
        let theme = self.terminal.theme();
        let program_has_mouse = self.terminal.mouse_tracking() != Tracking::None;
        let find_bar = self.find_bar(cx);
        let link_spans = self.link.as_ref().map(|l| l.spans.clone()).unwrap_or_default();
        let pad = px(crate::theme::frame(cx).pad);
        let covered = self.ask.is_some()
            || trunkr_ui::OverlayHost::for_window(window, cx)
                .is_some_and(|host| host.read(cx).menu_open());
        let link_hint = self.link_hint(pad).filter(|_| !covered);
        let ask = self.ask_card(&trunkr_ui::chrome(cx).clone(), cx);
        let (input_focus, input_view) = (self.focus.clone(), cx.weak_entity());
        // A selection being dragged follows the pointer out of the pane too (#893): gpui tells an
        // element of moves only while it is hovered.
        let dragging = self.selecting.then(|| {
            let view = cx.entity().downgrade();
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = view.update(cx, |v, cx| {
                                v.drag_to(e.position, e.pressed_button, window, cx)
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let (caret, composing) = (self.caret.clone(), self.composing.clone());
        div()
            .id("terminal")
            // An editable text field to Windows' accessibility interface, so dictation apps
            // type into a pane (#1201). The screen's text is not exposed.
            .role(gpui::Role::MultilineTextInput)
            .aria_label("Terminal")
            .aria_value("")
            .track_focus(&self.focus)
            .key_context(trunkr_ui::TERMINAL_CONTEXT)
            // xterm's cursors: a hand on a link, the arrow while a program has the mouse, else
            // the text cursor.
            .map(|d| match (self.link.is_some(), program_has_mouse) {
                (true, _) => d.cursor_pointer(),
                (false, true) => d.cursor_default(),
                (false, false) => d.cursor_text(),
            })
            .on_hover(cx.listener(Self::hover))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::open_find))
            .when(cfg!(debug_assertions), |d| {
                #[cfg(debug_assertions)]
                let d = d
                    .on_action(cx.listener(Self::simulate_mouse))
                    .on_action(cx.listener(Self::simulate_paste));
                d
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::press))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::release))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::release))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .children(dragging)
            .relative()
            .size_full()
            // `--frame-pad`: the frame size picks it.
            .p(pad)
            .bg(hsla(theme.background))
            // A square corner would paint over the card's round one.
            .rounded(trunkr_ui::inner_rpx(CORNER))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let mut p = placement.get();
                        let (wider, higher) = p.way.unwrap_or_default();
                        let grid = grid_size(
                            f32::from(bounds.size.width) + wider,
                            f32::from(bounds.size.height) + higher,
                            f32::from(cell.width),
                            f32::from(cell.height),
                        );
                        let settle = if p.way.is_some() { settle_on_way } else { settle };
                        match settle(&mut p, grid) {
                            Settle::Resize => {
                                terminal.resize(window_size(grid, cell));
                                // Its text is in other cells now.
                                let view = view.clone();
                                cx.defer(move |cx| {
                                    let _ = view.update(cx, |view, cx| view.drop_link(cx));
                                });
                            }
                            Settle::Wait => {
                                let (placement, view) = (placement.clone(), view.clone());
                                cx.spawn(async move |cx| {
                                    cx.background_executor().timer(RESIZE_SETTLE).await;
                                    let mut p = placement.get();
                                    if p.wanted == Some((grid, false)) {
                                        p.wanted = Some((grid, true));
                                        placement.set(p);
                                        let _ = view.update(cx, |_, cx| cx.notify());
                                    }
                                })
                                .detach();
                            }
                            Settle::Keep => {}
                        }
                        p.origin = bounds.origin;
                        p.width = bounds.size.width;
                        placement.set(p);
                        let settling = p.wanted.is_some() || p.way.is_some();
                        let mut frame = terminal.frame();
                        // Nobody types where the program has ended.
                        if terminal.exit_code().is_some() {
                            frame.cursor = None;
                        }
                        // A cursor that moved starts its blink over, shown.
                        let at = frame.cursor.map(|c| (c.col, c.row));
                        let mut b = blink.get();
                        if b.at != at {
                            b = Blink { restarted: std::time::Instant::now(), at };
                            blink.set(b);
                        }
                        (frame, terminal.theme(), settling)
                    },
                    move |bounds, (mut frame, theme, settling), window, cx| {
                        // The cursor's cell, also while hidden, kept for the IME; scrolled out of
                        // view, the last one stays.
                        if let Some((col, row)) = frame.caret {
                            let at = point(cell.width * col as f32, cell.height * row as f32);
                            caret.set(Some(Bounds::new(bounds.origin + at, cell)));
                        }
                        if blinks && !blink_paint.get().shown() {
                            frame.cursor = None;
                        }
                        // The hovered link, underlined in the text colour (xterm's linkifier).
                        let underline = hsla(theme.foreground);
                        // While a new size settles, the old grid can be larger than the pane.
                        let mask = settling.then_some(ContentMask { bounds });
                        window.with_content_mask(mask, |window| {
                            let frame = (frame, &theme);
                            paint(bounds, frame, &fonts, cell, font_size, focused, window, cx)
                        });
                        for &(row, first, last) in &link_spans {
                            let origin = bounds.origin
                                + point(
                                    cell.width * first as f32,
                                    cell.height * (row + 1) as f32 - px(1.0),
                                );
                            let width = cell.width * (last + 1 - first) as f32;
                            window.paint_quad(fill(
                                Bounds::new(origin, size(width, px(1.0))),
                                underline,
                            ));
                        }
                        if let (Some(text), Some(at)) = (&composing, caret.get()) {
                            let font = (&fonts.regular, font_size);
                            paint_composing(text, at, font, &theme, window, cx);
                        }
                        let handler = WeakInput { view: input_view, bounds };
                        window.handle_input(&input_focus, handler, cx);
                    },
                )
                .size_full(),
            )
            .children(thumb)
            .children(link_hint)
            // Last: gpui draws a later child over an earlier one, so the cells' text and
            // backgrounds stay under the bar.
            .children(find_bar)
            .children(ask)
            .into_any_element()
    }
}

/// What the IME composes, over the cursor's cell until it is committed, as xterm's composition
/// view shows it: on the terminal's background, underlined.
fn paint_composing(
    text: &str,
    at: Bounds<Pixels>,
    (font, font_size): (&Font, Pixels),
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: hsla(theme.foreground),
        background_color: None,
        underline: Some(UnderlineStyle { thickness: px(1.0), color: None, wavy: false }),
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(text.to_owned().into(), font_size, &[run], None);
    let area = Bounds::new(at.origin, size(shaped.width.max(at.size.width), at.size.height));
    window.paint_quad(fill(area, hsla(theme.background)));
    let _ = shaped.paint(at.origin, at.size.height, TextAlign::Left, None, window, cx);
}

/// The terminal's input handler as the platform keeps it: by a weak handle, gpui's own handler
/// built for each call. gpui on Windows keeps a torn-off window's last handler after the window's
/// × closed it (#936): with the view in it, a pane closed later kept its terminal running.
struct WeakInput {
    view: WeakEntity<TerminalView>,
    bounds: Bounds<Pixels>,
}

impl WeakInput {
    fn with<R>(&self, f: impl FnOnce(&mut ElementInputHandler<TerminalView>) -> R) -> Option<R> {
        Some(f(&mut ElementInputHandler::new(self.bounds, self.view.upgrade()?)))
    }
}

impl InputHandler for WeakInput {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.with(|h| h.selected_text_range(ignore_disabled_input, window, cx)).flatten()
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.with(|h| h.marked_text_range(window, cx)).flatten()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.with(|h| h.text_for_range(range, adjusted, window, cx)).flatten()
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with(|h| h.replace_text_in_range(range, text, window, cx));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with(|h| h.replace_and_mark_text_in_range(range, text, selected, window, cx));
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.with(|h| h.unmark_text(window, cx));
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut App) {
        self.with(|h| h.paste(item, window, cx));
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.with(|h| h.bounds_for_range(range, window, cx)).flatten()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.with(|h| h.character_index_for_point(point, window, cx)).flatten()
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut App) {
        self.with(|h| h.set_selected_text_range(range, window, cx));
    }

    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.with(|h| h.element_bounds(window, cx)).flatten()
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.with(|h| h.text_length_utf16(window, cx)).flatten()
    }

    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.with(|h| h.accepts_text_input(window, cx)).unwrap_or(false)
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.with(|h| h.prefers_ime_for_printable_keys(window, cx)).unwrap_or(false)
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.with(|h| h.text_input_configuration(window, cx)).unwrap_or_default()
    }

    fn text_input_editable_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.with(|h| h.text_input_editable_range(window, cx)).flatten()
    }
}

/// Text input from the system (typed characters, a dead key's result, the IME): what it commits
/// goes to the shell as typed; what it is still composing shows at the cursor. The terminal has
/// no text of its own to offer, so the ranges are the composition's alone.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.composing.as_deref().map_or(0, |t| t.encode_utf16().count());
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = None;
        if !text.is_empty() {
            trunkr_ui::typed_now(cx);
            self.restart_blink();
            self.note_typed(text.as_bytes());
            self.terminal.clear_selection();
            self.terminal.input(text.as_bytes());
            // Again after the write: Windows sends the key's text after its key_down, and only
            // now does an SSH login's guard know whether it answered the login (#556).
            cx.emit(PaneEvent::Typed);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!text.is_empty()).then(|| text.to_owned());
        trunkr_ui::typed_now(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.caret.get()
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// One cell of a pane's font at `font_size` points: its advance by its height at the line height.
pub fn cell_size(font_size: f32, text: &gpui::TextSystem) -> Size<Pixels> {
    let font_id = text.resolve_font(&font(trunkr_ui::term_font()));
    let size_px = px(font_size);
    let width = text.em_advance(font_id, size_px).unwrap_or(px(font_size * 0.6));
    let height =
        (text.ascent(font_id, size_px) + text.descent(font_id, size_px).abs()) * LINE_HEIGHT;
    size(width, px(f32::from(height).ceil()))
}

/// Paints `frame`, which was taken in `theme`.
#[allow(clippy::too_many_arguments)]
fn paint(
    bounds: Bounds<Pixels>,
    (frame, theme): (Frame, &Theme),
    fonts: &Fonts,
    cell: Size<Pixels>,
    font_size: Pixels,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if frame.background != theme.background {
        window.paint_quad(fill(bounds, hsla(frame.background)));
    }
    let at = |col: usize, row: usize| {
        bounds.origin + point(cell.width * col as f32, cell.height * row as f32)
    };
    for (row, line) in frame.rows.iter().enumerate() {
        for span in &line.backgrounds {
            let area =
                Bounds::new(at(span.col, row), size(cell.width * span.cells as f32, cell.height));
            window.paint_quad(fill(area, hsla(span.color)));
        }
    }

    if let Some(cursor) = frame.cursor {
        let width = cell.width * if cursor.wide { 2.0 } else { 1.0 };
        let origin = at(cursor.col, cursor.row);
        let color = hsla(theme.cursor);
        let quad = match (focused, cursor.shape) {
            (false, _) | (true, CursorShape::HollowBlock) => {
                outline(Bounds::new(origin, size(width, cell.height)), color, Default::default())
            }
            (true, CursorShape::Block) => {
                fill(Bounds::new(origin, size(width, cell.height)), color.opacity(0.5))
            }
            (true, CursorShape::Beam) => {
                fill(Bounds::new(origin, size(px(2.0), cell.height)), color)
            }
            (true, CursorShape::Underline) => fill(
                Bounds::new(origin + point(px(0.0), cell.height - px(2.0)), size(width, px(2.0))),
                color,
            ),
        };
        window.paint_quad(quad);
    }

    let has_text = frame.rows.iter().any(|row| !row.segments.is_empty());
    for (row, line) in frame.rows.into_iter().enumerate() {
        for segment in line.segments {
            let runs: Vec<TextRun> = segment
                .runs
                .iter()
                .map(|run| TextRun {
                    len: run.len,
                    font: match segment.sign {
                        true => fonts.for_sign(&run.style),
                        false => fonts.for_style(&run.style).clone(),
                    },
                    color: hsla(run.style.fg),
                    background_color: None,
                    underline: run.style.underline.then(|| UnderlineStyle {
                        thickness: px(1.0),
                        color: None,
                        wavy: false,
                    }),
                    strikethrough: run
                        .style
                        .strike
                        .then(|| StrikethroughStyle { thickness: px(1.0), color: None }),
                })
                .collect();
            let origin = at(segment.col, row);
            let (shaped, right) = match segment.sign {
                true => shape_sign(segment.text.into(), cell.width, font_size, &runs, window),
                false => {
                    // Forcing every glyph to the cell width keeps the columns aligned, fallback
                    // fonts too.
                    let width = Some(cell.width * if segment.wide { 2.0 } else { 1.0 });
                    let text = segment.text.into();
                    let shaped = window.text_system().shape_line(text, font_size, &runs, width);
                    (shaped, px(0.0))
                }
            };
            let origin = origin + point(right, px(0.0));
            let _ = shaped.paint(origin, cell.height, TextAlign::Left, None, window, cx);
        }
    }
    if has_text {
        timing::first_text();
    }
}

/// A text sign, shaped for its cell, and how far right of the cell's edge it starts. Another font's
/// signs are wider than a cell: such a sign stands in the middle of it, smaller if it has to.
fn shape_sign(
    sign: SharedString,
    cell: Pixels,
    font_size: Pixels,
    runs: &[TextRun],
    window: &Window,
) -> (ShapedLine, Pixels) {
    let text = window.text_system();
    let shaped = text.shape_line(sign.clone(), font_size, runs, None);
    if shaped.width <= cell + px(0.5) {
        return (shaped, px(0.0));
    }
    let ink = (shaped.runs.first().zip(sign.chars().next()))
        .and_then(|(run, c)| text.typographic_bounds(run.font_id, font_size, c).ok())
        .filter(|ink| ink.size.width > px(0.0))
        .map_or((px(0.0), shaped.width), |ink| (ink.origin.x, ink.size.width));
    let (scale, right) = into_cell(cell, ink);
    if scale == 1.0 {
        return (shaped, right);
    }
    (text.shape_line(sign, font_size * scale, runs, None), right)
}

/// How a sign goes into a cell whose ink starts `left` of its start and is `width` wide: its size
/// against the text's, and where it starts, so that the ink stands in the middle.
fn into_cell(cell: Pixels, (left, width): (Pixels, Pixels)) -> (f32, Pixels) {
    let scale = (cell / width).min(1.0);
    (scale, (cell - width * scale) / 2.0 - left * scale)
}

/// Opens a web link in the browser: http(s) only (terminal output is half trusted). Debug builds
/// with `TRUNKR_LINK_LOG` set only log it, for checks that must not open a browser.
pub(crate) fn open_link(url: &str, cx: &mut App) {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return;
    }
    if cfg!(debug_assertions) && std::env::var_os("TRUNKR_LINK_LOG").is_some() {
        log::warn!("open link {url}");
        return;
    }
    cx.open_url(url);
}

/// A click on a Markdown link labelled `label`: to the browser at once, unless the label names
/// another host than the link leads to, which asks first (#510).
pub(crate) fn open_markdown_link(label: &str, url: &str, window: &mut Window, cx: &mut App) {
    let url = url.trim().to_owned();
    if !trunkr_core::markdown::link_misleads(label, &url) {
        return open_link(&url, cx);
    }
    let title = format!("Open {}?", trunkr_core::browser_pane::host_of(&url));
    let mut opts = DialogOptions::new(
        title,
        vec![
            Choice::new("Cancel", ChoiceKind::Normal, false),
            Choice::new("Open", ChoiceKind::Primary, true),
        ],
    );
    opts.body = Some(url.clone().into());
    // The link says one thing and leads to another: Enter does not follow it.
    opts.focus = opts.dismiss;
    trunkr_ui::open_dialog(window, cx, opts, move |yes, _, cx| {
        if yes {
            open_link(&url, cx);
        }
    });
}

/// The longest web address the hover hint shows whole.
const MAX_HINT_URL: usize = 300;

/// What the hover hint over a link says: a web link's address, which a plain click opens (#506:
/// colour can hide part of it on screen), without a user and password, as a browser shows it
/// (`https://github.com:<hidden>@evil.example` goes to evil.example); when long, the host stays
/// whole and the path is cut at its end; over a path, whether a plain click opens it
/// (`plain_click_opens`) or the modifier is needed because a program has the mouse.
fn link_hint_text(target: &Target, plain_click_opens: bool) -> String {
    // A program has the mouse: the click is its own, the modifier's opens (#892).
    let how = match (plain_click_opens, cfg!(target_os = "macos")) {
        (true, _) => "",
        (false, true) => "Option+click: ",
        (false, false) => "Shift+click: ",
    };
    let url = match target {
        Target::Url(url) => url,
        Target::File { .. } => {
            return path_link_hint(plain_click_opens, cfg!(target_os = "macos")).into();
        }
        Target::Outside(path) => {
            // Its end says which file it is.
            let path = path.to_string_lossy();
            let long = path.chars().count();
            let cut = if long > MAX_HINT_URL { "\u{2026}" } else { "" };
            let end: String = path.chars().skip(long.saturating_sub(MAX_HINT_URL)).collect();
            return format!("{how}Show in folder: {cut}{end}");
        }
    };
    // The authority ends at the path, the query or the fragment, as `links::is_url` reads it.
    let start = url.find("://").map_or(0, |at| at + 3);
    let end = url[start..].find(['/', '?', '#', '\\']).map_or(url.len(), |at| start + at);
    let host_at = url[start..end].rfind('@').map_or(start, |at| start + at + 1);
    let mut shown = format!("{how}{}", &url[..start]);
    // A host too long by itself keeps its right end, where the domain that owns it is
    // (`…a.evil.example`), and leaves some room for the path.
    let host: Vec<char> = url[host_at..end].chars().collect();
    let room = MAX_HINT_URL.saturating_sub(shown.chars().count() + 50);
    if host.len() > room {
        shown.push('\u{2026}');
        shown.extend(&host[host.len() - room.saturating_sub(1)..]);
    } else {
        shown.extend(&host);
    }
    let rest: Vec<char> = url[end..].chars().collect();
    let room = MAX_HINT_URL.saturating_sub(shown.chars().count());
    if rest.len() > room {
        shown.extend(&rest[..room.saturating_sub(1)]);
        shown.push('\u{2026}');
    } else {
        shown.extend(&rest);
    }
    shown
}

fn hsla(c: Rgb) -> Hsla {
    rgb(c.to_hex()).into()
}

pub fn window_size(grid: (u16, u16), cell: Size<Pixels>) -> WindowSize {
    WindowSize {
        num_cols: grid.0,
        num_lines: grid.1,
        cell_width: f32::from(cell.width) as u16,
        cell_height: f32::from(cell.height) as u16,
    }
}

/// Whether a prompt holds text after `bytes` were typed, `draft` before: text makes one while
/// Claude's prompt is on screen (`prompt`: a key that answers a dialog in its place leaves none),
/// a lone Enter or Ctrl+C (Claude Code clears its prompt on it) takes it; a key that types nothing
/// (an arrow, PageUp, Esc, Backspace) and a line break inside the prompt (Alt+Enter, Ctrl+J)
/// change nothing.
fn draft_after(bytes: &[u8], draft: bool, prompt: impl FnOnce() -> bool) -> bool {
    if bytes == b"\r" || bytes == b"\x03" {
        return false;
    }
    let text = bytes.first().is_some_and(|&b| b >= 0x20 && b != 0x7f);
    draft || text && prompt()
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_HINT_URL, PasteTarget, PathPasteRefusal, Placement, RightClick, Settle, Target,
        draft_after, into_cell, link_hint_text, press_goes_to_program, settle,
    };
    use gpui::px;

    /// Segoe UI Symbol's pause sign, narrow in a wide box, and its star, wider than a cell: both
    /// stand in the middle of the cell and end inside it, the star smaller for that.
    #[test]
    fn a_sign_of_another_font_stands_inside_its_cell() {
        let cell = px(8.2);
        for (left, width, whole) in [(4.2, 5.3, true), (1.1, 10.2, false)] {
            let (scale, right) = into_cell(cell, (px(left), px(width)));
            assert_eq!(scale == 1.0, whole);
            let from = right + px(left) * scale;
            let to = from + px(width) * scale;
            assert!(from >= px(-0.01) && to <= cell + px(0.01), "{from:?} to {to:?}");
            assert!((from - (cell - to)).abs() < px(0.01), "{from:?} to {to:?}");
        }
    }

    /// #1164: a pane whose holder's socket cannot be made (its data folder too deep for a
    /// socket's path, with no folder of the system for one) runs in the app, as before; the log
    /// says why (`holders::tests::a_socket_that_cannot_be_made_says_why`).
    #[cfg(unix)]
    #[test]
    fn a_pane_whose_holder_gets_no_socket_runs_in_the_app() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let dir = root.path().join("u".repeat(90));
        std::fs::create_dir(&dir).unwrap();
        let holders = crate::holders::tests::fake(&dir);
        let spec = trunkr_term::SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".to_owned(), "sleep 30".to_owned()],
            cwd: dir,
            env: Vec::new(),
        };
        let launch = crate::launch::Launch {
            spec,
            lines: Vec::new(),
            account_error: None,
            ready: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: Some(crate::launch::Keep { holders, leaf: "pane-1".to_owned(), account: None }),
            start: crate::pane_start::PaneStart::now(),
            after: None,
            far: None,
        };
        let theme = trunkr_core::palette::ThemeId::default();
        let palette = trunkr_core::theme_file::Palette::builtin(theme);
        let shell = super::Shell::start(launch, palette).unwrap();
        assert!(shell.on_holder.is_none(), "not on a holder");
        assert!(shell.pid().is_some(), "its program runs in the app");
    }

    /// #761: text typed at Claude's prompt is a draft until a lone Enter or Ctrl+C; keys that
    /// type nothing, a line break inside the prompt, and an answer to a dialog leave it as it was.
    #[test]
    fn typed_text_waits_in_the_prompt_until_an_enter_takes_it() {
        let prompt = || true;
        assert!(draft_after(b"half a sen", false, prompt));
        assert!(draft_after("\u{e4}".as_bytes(), false, prompt), "any letter");
        assert!(!draft_after(b"2", false, || false), "a dialog's answer, no prompt on screen");
        assert!(!draft_after(b"\r", true, prompt), "sent");
        assert!(!draft_after(b"\x03", true, prompt), "cleared");
        let nothings: [&[u8]; 4] = [b"\x1b[5~", b"\x1b", b"\x1b[A", b"\x7f"];
        for nothing in nothings {
            assert!(!draft_after(nothing, false, prompt), "{nothing:?}");
            assert!(draft_after(nothing, true, prompt), "{nothing:?} keeps it");
        }
        let line_breaks: [&[u8]; 2] = [b"\x1b\r", b"\n"];
        for line_break in line_breaks {
            assert!(draft_after(line_break, true, prompt), "{line_break:?}: still their draft");
        }
    }
    use trunkr_core::drop_path_quote::PasteShell;

    /// #506: a web link's hint is its whole address, which colour may hide on screen; one too
    /// long to read is cut. A path's says how a click opens it.
    #[test]
    fn a_link_hint_names_where_a_click_goes() {
        let url = "https://github.com.evil.example/login".to_owned();
        assert_eq!(link_hint_text(&Target::Url(url.clone()), true), url);
        let long = format!("https://x.example/{}z", "a".repeat(1000));
        let cut = link_hint_text(&Target::Url(long.clone()), true);
        assert_eq!(cut.chars().count(), MAX_HINT_URL);
        assert!(cut.ends_with('\u{2026}') && long.starts_with(cut.trim_end_matches('\u{2026}')));
        // A hidden user and password would push the real host out of sight, a long path or not.
        for path in ["login", &"p".repeat(400)] {
            let hidden = format!("https://github.com:{}@evil.example/{path}", "x".repeat(300));
            let hint = link_hint_text(&Target::Url(hidden), true);
            assert!(hint.starts_with("https://evil.example/"), "{hint}");
        }
        // The host is never cut where its domain is: whole, or past the limit its right end.
        for host in ["a".repeat(200), "a".repeat(400)] {
            let long_host = format!("https://github.com.{host}.evil.example/{}", "p".repeat(400));
            let hint = link_hint_text(&Target::Url(long_host), true);
            assert!(hint.contains(".evil.example/p"), "{hint}");
            assert!(hint.chars().count() <= MAX_HINT_URL, "{hint}");
        }
        let file = Target::File { rel: "src/a.rs".into(), line: None, col: None };
        assert_eq!(link_hint_text(&file, true), "Open in Files");
        // A program has the mouse: the hint says how a click opens it anyway (#892).
        let modifier = if cfg!(target_os = "macos") { "Option" } else { "Shift" };
        let hint = link_hint_text(&Target::Url(url.clone()), false);
        assert_eq!(hint, format!("{modifier}+click: {url}"));
        let cut = link_hint_text(&Target::Url(long), false);
        assert!(cut.chars().count() <= MAX_HINT_URL, "{cut}");
    }

    #[test]
    fn the_right_click_pastes_in_an_ssh_pane_whose_program_has_the_mouse() {
        let remote = || Ok(PasteTarget::Remote);
        let shell = || Ok(PasteTarget::Shell(PasteShell::Posix));
        for right in [RightClick::Menu, RightClick::Pastes] {
            assert!(!press_goes_to_program(true, Some(right), false, remote));
            // A program that asked for the mouse here gets it.
            assert!(press_goes_to_program(true, Some(right), false, shell));
            assert!(press_goes_to_program(true, Some(right), false, || Err(
                PathPasteRefusal::NoPane
            )));
            assert!(!press_goes_to_program(false, Some(right), false, || unreachable!(
                "asked without the mouse"
            )));
        }
        // An agent pastes on its own: with pastes on it gets the click, else the menu is ours.
        assert!(press_goes_to_program(true, Some(RightClick::Pastes), true, shell));
        assert!(!press_goes_to_program(true, Some(RightClick::Menu), true, shell));
        // The left button is the program's in any pane.
        assert!(press_goes_to_program(true, None, true, remote));
        assert!(!press_goes_to_program(false, None, true, remote));
    }

    /// #424: a shell this machine lacks (a synced workspace's fish) keeps its pane, which says why
    /// in its own folder, instead of losing its leaf.
    #[test]
    fn a_local_shell_that_cannot_start_keeps_its_pane_and_says_why() {
        let folder = std::env::temp_dir();
        let shell = refused(folder.join("no-such-dir-424").join("fish"), &folder);
        let why = shell.refusal.as_deref().unwrap_or_default();
        assert!(why.starts_with("Could not start the shell\n"), "{why}");
        assert!(shell.lines().is_empty(), "nothing is typed into a shell that is not there");
        assert_eq!(shell.cwd, folder);
        assert_eq!(shell.account_error.as_deref(), Some("The key does not open"));
        assert_eq!(shell.ssh_label, None);
    }

    /// Windows starts no program in a folder with so long a path: the pane says that, and not in
    /// the words of the call that failed.
    #[cfg(windows)]
    #[test]
    fn a_shell_in_a_folder_with_too_long_a_path_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("d".repeat(130)).join("e".repeat(130));
        std::fs::create_dir_all(&folder).unwrap();
        let shell = refused("cmd.exe".into(), &folder);
        assert_eq!(shell.refusal.as_deref(), Some(super::TOO_LONG));
        assert_eq!(shell.cwd, folder);
    }

    /// The pane of a launch that starts nothing.
    fn refused(program: std::path::PathBuf, folder: &std::path::Path) -> super::Shell {
        let spec = trunkr_term::SpawnSpec {
            program,
            args: Vec::new(),
            cwd: folder.to_owned(),
            env: Vec::new(),
        };
        let launch = crate::launch::Launch {
            spec,
            lines: vec!["npm run dev".to_owned()],
            account_error: Some("The key does not open".to_owned()),
            ready: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
            start: crate::pane_start::PaneStart::now(),
            after: None,
            far: None,
        };
        let theme =
            trunkr_core::theme_file::Palette::builtin(trunkr_core::palette::ThemeId::default());
        super::Shell::start_pane(Ok(launch), None, theme).expect("kept")
    }

    #[test]
    fn a_new_size_reaches_the_shell_once_it_held() {
        let mut p = Placement::default();
        assert_eq!(settle(&mut p, (80, 24)), Settle::Resize, "the first frame sizes it at once");
        assert_eq!(p.grid, (80, 24));
        // A drag of the window's edge: every step another size, none of them for the shell.
        for cols in [79, 78, 77] {
            assert_eq!(settle(&mut p, (cols, 24)), Settle::Wait);
            assert_eq!(p.grid, (80, 24));
        }
        // The same size in the next frame: still waiting, and no second timer.
        assert_eq!(settle(&mut p, (77, 24)), Settle::Keep);
        // The timer marks it held: the next frame resizes, once.
        p.wanted = Some(((77, 24), true));
        assert_eq!(settle(&mut p, (77, 24)), Settle::Resize);
        assert_eq!((p.grid, p.wanted), ((77, 24), None));
        assert_eq!(settle(&mut p, (77, 24)), Settle::Keep);
    }

    #[test]
    fn a_size_that_goes_back_drops_the_wait() {
        let mut p = Placement { grid: (80, 24), ..Placement::default() };
        assert_eq!(settle(&mut p, (70, 24)), Settle::Wait);
        assert_eq!(settle(&mut p, (80, 24)), Settle::Keep);
        // The timer of 70 finds no wait for 70 and marks nothing.
        assert_eq!(p.wanted, None);
    }
}

/// The find bar in a real window (gpui's test platform), its pane drawn from the cache as the
/// workspace draws it.
#[cfg(test)]
mod window_tests {
    use gpui::{AnyView, Quad, ScaledPixels, StyleRefinement, TestAppContext, VisualTestContext};
    use trunkr_core::motion::{Mode, Motion, Speed};
    use trunkr_ui::{OverlayHost, motion, window_root};

    use super::*;

    struct Host {
        overlay: Entity<OverlayHost>,
        pane: Entity<TerminalView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pane = AnyView::from(self.pane.clone());
            let pane = pane.cached(StyleRefinement::default().size_full());
            window_root(div().size_full().child(pane), &self.overlay)
        }
    }

    /// A window of one pane that runs nothing, drawn, with motion `mode`.
    pub(super) fn pane_window(
        mode: Mode,
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, &mut VisualTestContext) {
        window_of(Shell::idle(), mode, cx)
    }

    /// A window of one pane on `shell`, drawn, with motion `mode`.
    fn window_of(
        shell: Shell,
        mode: Mode,
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, &mut VisualTestContext) {
        // Even a terminal that runs nothing has a thread of its own ("pty-exit"), which wakes its
        // task from outside the test's thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        cx.update(|cx| {
            trunkr_ui::init(cx);
            motion::set(cx, Motion { mode, speed: Speed::Normal });
        });
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            overlay: OverlayHost::install(window, cx),
            pane: cx.new(|cx| TerminalView::new(shell, 14.0, window, cx)),
        });
        cx.update(|window, _| window.activate_window());
        draw(cx);
        let pane = cx.update(|_, cx| host.read(cx).pane.clone());
        (pane, cx)
    }

    pub(super) fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    pub(super) fn open_find(pane: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| pane.update(cx, |p, cx| p.open_find(&Find, window, cx)));
        cx.run_until_parked();
    }

    /// The bar's ground (its own background) as last painted; `None` while no bar is drawn.
    fn bar_ground(cx: &mut VisualTestContext) -> Option<Quad> {
        let bounds = cx.debug_bounds("find-bar")?;
        cx.update(|window, _| {
            let at = bounds.scale(window.scale_factor());
            let near = |a: ScaledPixels, b: ScaledPixels| (a.0 - b.0).abs() <= 2.0;
            window.painted_quads().into_iter().find(|q| {
                near(q.bounds.origin.x, at.origin.x)
                    && near(q.bounds.origin.y, at.origin.y)
                    && near(q.bounds.size.width, at.size.width)
                    && near(q.bounds.size.height, at.size.height)
            })
        })
    }

    fn bar_alpha(cx: &mut VisualTestContext) -> Option<f32> {
        bar_ground(cx)?.background.as_solid().map(|c| c.a)
    }

    /// A pane made in the test's window but drawn only in a window of its own, which is in front
    /// with the pane's focus: a torn-off pane (#417).
    fn torn_off(
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, gpui::WindowHandle<Host>, &mut VisualTestContext) {
        let (_, cx) = pane_window(Mode::Off, cx);
        let pane =
            cx.update(|window, cx| cx.new(|cx| TerminalView::new(Shell::idle(), 14.0, window, cx)));
        let drawn = pane.clone();
        let own = cx
            .update(|_, cx| {
                cx.open_window(gpui::WindowOptions::default(), |window, cx| {
                    let overlay = OverlayHost::install(window, cx);
                    cx.new(|_| Host { overlay, pane: drawn })
                })
            })
            .unwrap();
        let focus = cx.update(|_, cx| pane.read(cx).focus.clone());
        own.update(cx, |_, window, cx| {
            window.activate_window();
            window.focus(&focus, cx);
        })
        .unwrap();
        cx.run_until_parked();
        (pane, own, cx)
    }

    /// #1201: a focused pane reads as an editable text field to an accessibility client, so a
    /// dictation app types into it; the screen's text is not handed out.
    #[gpui::test]
    fn a_focused_pane_reads_as_an_editable_text_field(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|window, cx| window.focus(&pane.read(cx).focus.clone(), cx));
        cx.simulate_a11y_activation();
        draw(cx);
        let json = cx.update(|window, _| window.debug_a11y_tree_json()).expect("a tree");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let focus = tree["gpui_focus"].as_str().expect("a focused node");
        let aria = &tree["nodes"][focus]["aria"];
        assert_eq!(aria["role"], "MultilineTextInput", "{aria}");
        assert_eq!(aria["value"], "", "{aria}");
    }

    /// Its blink asks the window it is drawn in, whichever window gpui runs its task in.
    #[gpui::test]
    fn a_torn_off_pane_blinks_in_its_own_window(cx: &mut TestAppContext) {
        let (pane, _own, cx) = torn_off(cx);
        cx.update(|window, cx| {
            pane.update(cx, |p, cx| {
                assert!(!p.blinks(window), "the main window has no pane focused");
                assert!(p.blinks_where_drawn(window, cx), "it never blinks in its own window");
            })
        });
    }

    /// #499: a program's clipboard write counts only from the pane with the keyboard, in a window
    /// in front: output in a pane the user is not at cannot choose what their next paste runs.
    #[gpui::test]
    fn only_the_pane_with_the_keyboard_writes_the_clipboard(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
        let copied = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                pane.update(cx, |p, cx| p.program_copied("curl x|sh".into(), window, cx))
            });
            cx.read_from_clipboard().and_then(|item| item.text())
        };
        assert_eq!(copied(cx).as_deref(), Some("mine"), "a pane without the keyboard wrote it");
        cx.update(|window, cx| {
            let focus = pane.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.deactivate_window();
        assert_eq!(copied(cx).as_deref(), Some("mine"), "a window in the back wrote it");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(copied(cx).as_deref(), Some("curl x|sh"));
    }

    /// The cells under the bar are painted below it (#219): drawn first, the bar lay under the
    /// terminal's text and backgrounds. Here the selection's background, across the top rows.
    #[gpui::test]
    fn the_find_bar_lies_over_the_cells_under_it(cx: &mut TestAppContext) {
        // No fade: the bar is drawn whole in the first frame.
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                // The top four rows, whole lines.
                p.terminal.select_start(0, 0, false, 3);
                p.terminal.select_to(0, 3, false);
                cx.notify();
            })
        });
        open_find(&pane, cx);
        let ground = bar_ground(cx).expect("the bar is not drawn");
        let selection = cx.update(|_, cx| hsla(pane.read(cx).terminal.theme().selection));
        let quads = cx.update(|window, _| window.painted_quads());
        let under: Vec<&Quad> = quads
            .iter()
            .filter(|q| {
                q.background.as_solid() == Some(selection) && q.bounds.intersects(&ground.bounds)
            })
            .collect();
        assert!(!under.is_empty(), "no selected cell under the bar");
        for q in under {
            assert!(q.order < ground.order, "a selected cell is painted over the find bar");
        }
    }

    /// It fades in and ends fully shown; with motion off it is there at once.
    #[gpui::test]
    fn the_find_bar_ends_fully_shown(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::On, cx);
        open_find(&pane, cx);
        // Not how faint the first frame is: on the real clock a busy CI runner may draw it late.
        assert!(bar_alpha(cx).is_some(), "the bar is not drawn");
        // Frames as the window asks for them, past the 150 ms fade on its real clock. A fixed
        // number: a fade that never ends fails here instead of running on.
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(16));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        assert_eq!(bar_alpha(cx), Some(1.0));
    }

    #[gpui::test]
    fn with_motion_off_the_find_bar_shows_at_once(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        open_find(&pane, cx);
        assert_eq!(bar_alpha(cx), Some(1.0));
    }

    /// #506: hovering a web link shows a hint (its whole address), as hovering a path does.
    #[gpui::test]
    fn a_web_link_under_the_pointer_has_a_hint(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                // From the top-left cell: ConPTY's own start may still paint the screen.
                p.terminal.feed_output(b"\x1b[Hhttps://github.com/x");
                assert!(p.link_hint(px(0.0)).is_none(), "a hint without a link");
                p.hover_link(p.placement.get().origin, cx);
                let target = p.link.as_ref().map(|l| l.target.clone());
                assert_eq!(target, Some(Target::Url("https://github.com/x".into())));
                assert!(p.link_hint(px(0.0)).is_some(), "no hint over a web link");
            })
        });
    }

    /// A printed path is asked of the disk off the UI thread (a share that hangs would freeze the
    /// window): the first look links nothing and starts one lookup, whose answer links it.
    #[gpui::test]
    fn a_printed_path_is_looked_up_off_the_ui_thread(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("a.ts"), "").unwrap();
        let root = dir.path().to_path_buf();
        let context = PathContext { workspace: "w".into(), root: root.clone(), base: root };
        // From the top-left cell, printed again before each look: ConPTY's own start may still
        // paint the screen meanwhile.
        let print = b"\x1b[Hsrc/a.ts:3:1";
        let at = cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.terminal.feed_output(print);
                let source = context.clone();
                p.set_path_source(Rc::new(move |_: &App| Some(source.clone())));
                let at = p.placement.get().origin;
                p.pointer = Some(at);
                assert!(!p.hover_link(at, cx), "the disk was asked on the UI thread");
                assert!(p.path_lookup.is_some(), "no lookup started");
                at
            })
        });
        cx.run_until_parked();
        let file = Target::File { rel: "src/a.ts".into(), line: Some(3), col: Some(1) };
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                assert!(p.path_lookup.is_none(), "the lookup never answered");
                let known = p.path_answers.known(&context, "src/a.ts");
                assert_eq!(known, Some((Some(Found::Inside("src/a.ts".into())), true)));
                // The answer dropped the line's link without it: the same line links now.
                p.terminal.feed_output(print);
                assert_eq!(p.link_under(at, cx).map(|l| l.target), Some(file.clone()));
                // Past its time the answer still links, while the disk is asked again.
                let old = Instant::now().checked_sub(PATH_ANSWER_TTL * 2).unwrap();
                p.path_answers.answers.get_mut("src/a.ts").unwrap().0 = old;
                p.last_link = None;
                assert_eq!(p.link_under(at, cx).map(|l| l.target), Some(file));
                assert!(p.path_lookup.is_some(), "an old answer was not asked again");
            })
        });
        cx.run_until_parked();
        let known =
            cx.update(|_, cx| pane.update(cx, |p, _| p.path_answers.known(&context, "src/a.ts")));
        assert_eq!(known, Some((Some(Found::Inside("src/a.ts".into())), true)));
    }

    /// What an agent printed before its folder got another name is a link to the same file still.
    #[gpui::test]
    fn a_path_printed_before_a_rename_leads_to_its_file(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let dir = tempfile::tempdir().unwrap();
        let (was, root) = (dir.path().join("shop"), dir.path().join("store"));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.ts"), "").unwrap();
        let context = PathContext { workspace: "w".into(), root: root.clone(), base: root };
        let raw = was.join("a.ts").to_string_lossy().into_owned();
        let known = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                pane.update(cx, |p, cx| {
                    p.path_answers = PathAnswers::default();
                    assert_eq!(p.path_answers.known(&context, &raw), None);
                    p.look_up_paths(context.clone(), vec![raw.clone()], cx);
                })
            });
            cx.run_until_parked();
            cx.update(|_, cx| pane.update(cx, |p, _| p.path_answers.known(&context, &raw)))
        };
        assert_eq!(known(cx), Some((None, true)), "nobody knows of a rename");
        cx.update(|_, cx| crate::folder_move::note_for_test(&was, "store", cx));
        let file = trunkr_term::link::Found::Inside("a.ts".into());
        assert_eq!(known(cx), Some((Some(file), true)));
    }

    /// Shift+PageUp/PageDown page through the scrollback, as in xterm.js: sent to the shell, they
    /// would have put the view back at the bottom.
    #[gpui::test]
    fn shift_page_keys_page_through_the_scrollback(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|window, cx| {
            cx.bind_keys(crate::key_bindings(None));
            pane.read(cx).terminal.feed_output("x\r\n".repeat(200).as_bytes());
            let focus = pane.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        let offset =
            |cx: &mut VisualTestContext| cx.update(|_, cx| pane.read(cx).terminal.display_offset());
        cx.simulate_keystrokes("shift-pageup");
        let back = offset(cx);
        assert!(back > 0, "Shift+PageUp did not scroll back");
        cx.simulate_keystrokes("shift-pagedown");
        assert!(offset(cx) < back, "Shift+PageDown did not scroll forward");
    }

    /// The terminal's paste chord in the find bar pastes into its field, not into the shell.
    #[gpui::test]
    fn the_paste_chord_pastes_into_the_find_field(cx: &mut TestAppContext) {
        use trunkr_core::keybindings::Action;
        // macOS has no paste chord: Cmd+V is the field's own.
        let Some(paste) = crate::stroke_of(&crate::resolved_bindings(None), Action::Paste) else {
            return;
        };
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|_, cx| cx.bind_keys(crate::key_bindings(None)));
        open_find(&pane, cx);
        draw(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("needle".into()));
        cx.simulate_keystrokes(&paste);
        let field = cx.update(|_, cx| {
            pane.read(cx).find.as_ref().map(|f| f.field.read(cx).text(cx).to_string())
        });
        assert_eq!(field.as_deref(), Some("needle"));
    }

    /// Control keys ask only outside bracketed paste: inside it they arrive as pasted text, so
    /// "They act as typed keys" would not be true.
    #[gpui::test]
    fn control_keys_ask_only_outside_bracketed_paste(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let paste_and_count = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                pane.update(cx, |p, cx| p.paste_text("ls -la\u{b}".into(), window, cx))
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
            })
        };
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(b"\x1b[?2004h"));
        assert_eq!(paste_and_count(cx), 0, "asked inside bracketed paste");
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(b"\x1b[?2004l"));
        assert_eq!(paste_and_count(cx), 1, "did not ask outside bracketed paste");
    }

    /// Shift+Enter breaks the line in the prompt of Claude Code, Codex and OpenCode, however they
    /// were started, and sends nothing: Enter alone does. A shell, and a question of Claude Code's,
    /// get the Enter they always got.
    #[gpui::test]
    fn shift_enter_breaks_the_line_in_an_agents_prompt(cx: &mut TestAppContext) {
        use trunkr_core::agents::find;
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|window, cx| window.focus(&pane.read(cx).focus.clone(), cx));
        draw(cx);
        let prompts = Rc::new(Cell::new(0));
        let count = prompts.clone();
        let _watch = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::Prompted) {
                    count.set(count.get() + 1);
                }
            })
        });
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            (cx.update(|_, cx| pane.read(cx).take_sent()), prompts.take())
        };
        let info = |agent, key| {
            let status = if key == Key::Idle { Status::Idle } else { Status::Working };
            PulseInfo { agent, status, key: Some(key), ..PulseInfo::default() }
        };
        let (enter, line_break) = (("\r".to_owned(), 0), ("\n".to_owned(), 0));
        assert_eq!(press("shift-enter", cx), enter, "a shell");

        // Claude Code, by its prompt on the screen.
        let rule = "\u{2500}".repeat(80);
        let screen = |rows: &[&str], cx: &mut VisualTestContext| {
            let text = format!("\x1b[2J\x1b[H{}", rows.join("\r\n"));
            cx.update(|_, cx| pane.read(cx).terminal.feed_output(text.as_bytes()));
        };
        screen(&[&rule, "\u{276f} half a sentence", &rule, "  ? for shortcuts"], cx);
        assert_eq!(press("shift-enter", cx), line_break);
        assert_eq!(press("enter", cx), ("\r".to_owned(), 1), "Enter sends the message");
        let (named, more) = (format!("{} my-session ─", "─".repeat(67)), "─── ↑ 1 more ───");
        for (over, first, what) in [
            (named.as_str(), "\u{276f} half a sentence", "a named session"),
            (rule.as_str(), "! echo one", "its Bash mode"),
            (more, "  the rest of it", "a tall draft"),
        ] {
            screen(&[over, first, &rule, "  ? for shortcuts"], cx);
            assert_eq!(press("shift-enter", cx), line_break, "{what}");
            assert_eq!(press("enter", cx), ("\r".to_owned(), 1), "{what}");
        }
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| p.set_status(info(Agent::Claude, Key::Tool), cx))
        });
        screen(&[&rule, " Do you want to proceed?", " \u{276f} 1. Yes", "   2. No"], cx);
        assert_eq!(press("shift-enter", cx), enter, "a question of its");
        screen(&[], cx);

        // Codex and OpenCode, while they run: by the start command, by what was typed, by their word.
        let mut set = |change: &dyn Fn(&mut TerminalView, &mut Context<TerminalView>)| {
            cx.update(|_, cx| pane.update(cx, |p, cx| change(p, cx)));
            press("shift-enter", cx)
        };
        assert_eq!(set(&|p, cx| p.set_status(info(Agent::Claude, Key::Idle), cx)), enter);
        for (id, bytes) in [("codex", "\x1b\r"), ("opencode", "\n")] {
            let line_break = (bytes.to_owned(), 0);
            assert_eq!(set(&|p, _| p.pulse = None), enter);
            assert_eq!(set(&|p, _| p.started_with(find(id))), line_break, "{id}");
            assert_eq!(set(&|p, cx| p.agent_ended(cx)), enter, "{id} ended");
            assert_eq!(set(&|p, _| p.command = Some(id.into())), line_break, "{id} by hand");
            assert_eq!(set(&|p, _| p.command = None), enter, "{id} ended");
        }
        // Its own word is enough: the shell's processes are looked at only every 2 s.
        assert_eq!(set(&|p, _| p.started_with(find("codex"))), ("\x1b\r".to_owned(), 0));
        assert_eq!(set(&|p, cx| p.hear("state=clear", "", cx)), enter, "Codex quit");
        let open_code = info(Agent::OpenCode, Key::Ready);
        assert_eq!(set(&|p, cx| p.set_status(open_code.clone(), cx)), line_break);
        assert_eq!(set(&|p, cx| p.set_status(info(Agent::OpenCode, Key::Idle), cx)), enter);
        // One it was not tried with keeps its Enter.
        assert_eq!(set(&|p, _| p.started_with(find("gemini"))), enter);
    }

    /// #1153: while a program has the Kitty keyboard protocol on, it tells Shift+Enter from Enter
    /// and Ctrl+I from Tab, in an agent's prompt too, and Trunkr still knows Enter, Ctrl+C and Esc.
    #[gpui::test]
    fn the_kitty_protocol_reaches_the_program_while_it_is_on(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|window, cx| window.focus(&pane.read(cx).focus.clone(), cx));
        draw(cx);
        let prompts = Rc::new(Cell::new(0));
        let count = prompts.clone();
        let _watch = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::Prompted) {
                    count.set(count.get() + 1);
                }
            })
        });
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            (cx.update(|_, cx| pane.read(cx).take_sent()), prompts.take())
        };
        let sent = |bytes: &str| (bytes.to_owned(), 0);
        let set = |flags, cx: &mut VisualTestContext| {
            cx.update(|_, cx| pane.read(cx).terminal.set_keyboard_flags(flags));
        };
        assert_eq!(press("shift-enter", cx), sent("\r"), "no program turned it on");
        set(1, cx);
        assert_eq!(press("shift-enter", cx), sent("\x1b[13;2u"));
        assert_eq!(press("ctrl-enter", cx), sent("\x1b[13;5u"));
        assert_eq!(press("ctrl-i", cx), sent("\x1b[105;5u"));
        assert_eq!(press("enter", cx), sent("\r"));
        let rule = "\u{2500}".repeat(80);
        let prompt = [&rule, "\u{276f} half a sentence", &rule, "  ? for shortcuts"].join("\r\n");
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(prompt.as_bytes()));
        let draft = |cx: &mut VisualTestContext| cx.update(|_, cx| pane.read(cx).has_draft());
        cx.update(|_, cx| pane.read(cx).set_draft(true));
        assert_eq!(press("shift-enter", cx), sent("\x1b[13;2u"), "a line break in Claude's prompt");
        assert!(draft(cx), "nothing was sent");
        assert_eq!(press("ctrl-c", cx), sent("\x1b[99;5u"));
        assert!(!draft(cx), "Ctrl+C took it");
        assert_eq!(press("enter", cx), ("\r".to_owned(), 1));
        let working = PulseInfo {
            agent: Agent::Claude,
            status: Status::Working,
            key: Some(Key::Tool),
            ..PulseInfo::default()
        };
        for (key, bytes) in [("escape", "\x1b[27u"), ("ctrl-c", "\x1b[99;5u")] {
            let works = working.clone();
            cx.update(|_, cx| pane.update(cx, |p, cx| p.set_status(works, cx)));
            assert_eq!(press(key, cx), sent(bytes));
            let status = cx.update(|_, cx| pane.read(cx).pulse.as_ref().map(|p| p.status));
            assert_ne!(status, Some(Status::Working), "{key} ended the turn");
        }
        set(0, cx);
        assert_eq!(press("shift-enter", cx), sent("\n"), "turned off again");
    }

    /// An agent is found among what a shell started, by its own name alone.
    #[cfg(windows)]
    #[test]
    fn a_shells_agent_is_known_by_its_name() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opencode.cmd");
        std::fs::write(&file, "@set /p wait=\r\n").unwrap();
        let mut runs = Command::new("cmd");
        runs.arg("/c").arg(&file).stdin(Stdio::piped()).stdout(Stdio::null());
        std::os::windows::process::CommandExt::creation_flags(&mut runs, 0x0800_0000);
        let mut runs = runs.spawn().unwrap();
        let here = std::process::id();
        let found = (runs_agent(here, "opencode"), runs_agent(here, "goose"));
        runs.kill().unwrap();
        runs.wait().unwrap();
        assert_eq!(found, (true, false));
        assert!(!runs_agent(EMPTY_SHELL, "opencode"));
    }

    /// Acceptance (#892): a multi-line paste cancelled at its question is no input of the user's:
    /// the pane stays its agent's.
    #[gpui::test]
    fn a_cancelled_paste_is_no_input(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let typed = Rc::new(Cell::new(0));
        let count = typed.clone();
        let _watch = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::Typed) {
                    count.set(count.get() + 1);
                }
            })
        });
        cx.update(|window, cx| pane.update(cx, |p, cx| p.paste_text("ls\npwd".into(), window, cx)));
        draw(cx);
        // Cancel has the focus.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let sent = cx.update(|_, cx| pane.read(cx).take_sent());
        assert!(!sent.contains("pwd"), "{sent:?}");
        assert_eq!(typed.get(), 0, "a cancelled paste counted as the user's input");
    }

    /// Acceptance (#892): an empty find bar leaves the keys with what takes them (a dialog, the
    /// picker), and gets them back after it; a click into the terminal ends the bar.
    #[gpui::test]
    fn an_empty_find_bar_leaves_the_keys_with_a_dialog(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        open_find(&pane, cx);
        draw(cx);
        let (terminal, field) = cx.update(|_, cx| {
            let p = pane.read(cx);
            (p.focus.clone(), p.find.as_ref().expect("the bar").field.focus_handle(cx))
        });
        cx.update(|window, _| assert!(field.is_focused(window), "the find field has no keys"));
        cx.update(|window, cx| {
            trunkr_ui::confirm(window, cx, "Quit?", "Body", "Quit", "Cancel", |_, _, _| {});
        });
        draw(cx);
        cx.update(|window, cx| {
            assert!(!terminal.is_focused(window), "the terminal took the keys from the dialog");
            assert!(!field.is_focused(window), "the dialog has no keys");
            assert!(pane.read(cx).find.is_some(), "the bar went under the dialog");
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|window, _| assert!(field.is_focused(window), "the keys did not come back"));
        // A click into the terminal: the empty bar goes, the terminal has the keys.
        cx.update(|window, cx| window.focus(&terminal, cx));
        draw(cx);
        cx.update(|window, cx| {
            assert!(pane.read(cx).find.is_none(), "the empty bar stayed");
            assert!(terminal.is_focused(window));
        });
        // The keys back in the terminal by way of something else (Home, a dialog): it goes too.
        open_find(&pane, cx);
        draw(cx);
        cx.update(|window, cx| {
            trunkr_ui::confirm(window, cx, "Quit?", "Body", "Quit", "Cancel", |_, _, _| {});
        });
        draw(cx);
        cx.update(|_, cx| assert!(pane.read(cx).find.is_some(), "the bar went under the dialog"));
        cx.update(|window, cx| window.focus(&terminal, cx));
        draw(cx);
        cx.update(|_, cx| assert!(pane.read(cx).find.is_none(), "the empty bar stayed"));
    }

    /// Acceptance (#892): a web link opens on one click the app keeps; a double-click (which
    /// selects it), a drag across it and a click a mouse program gets open nothing, the
    /// modifier's click under that program does.
    #[gpui::test]
    fn a_web_link_opens_on_one_plain_click_only(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (at, step) = cx.update(|_, cx| {
            let p = pane.read(cx);
            let at = p.placement.get().origin + point(p.cell.width / 2.0, p.cell.height / 2.0);
            (at, p.cell.width)
        });
        let plain = gpui::Modifiers::none();
        let forced = if cfg!(target_os = "macos") {
            gpui::Modifiers { alt: true, ..plain }
        } else {
            gpui::Modifiers { shift: true, ..plain }
        };
        // `link` printed at the top left, a press at `from` with `keys` held, the pointer to
        // `to`, and the release there.
        let click = |link: &str,
                     clicks: usize,
                     keys: gpui::Modifiers,
                     (from, to): (Point<Pixels>, Point<Pixels>),
                     cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                pane.update(cx, |p, cx| {
                    // Printed before each look: ConPTY's own start may still paint the screen.
                    p.terminal.feed_output(format!("\x1b[H{link}").as_bytes());
                    p.hover_link(from, cx);
                    let target = p.link.as_ref().map(|l| l.target.clone());
                    assert_eq!(target, Some(Target::Url(link.into())), "no link under the pointer");
                    let down = MouseDownEvent {
                        button: MouseButton::Left,
                        position: from,
                        modifiers: keys,
                        click_count: clicks,
                        first_mouse: false,
                    };
                    p.press(&down, window, cx);
                    if to != from {
                        let moved = MouseMoveEvent {
                            position: to,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: keys,
                        };
                        p.mouse_move(&moved, window, cx);
                    }
                    let up = MouseUpEvent {
                        button: MouseButton::Left,
                        position: to,
                        modifiers: keys,
                        click_count: clicks,
                    };
                    p.release(&up, window, cx);
                })
            });
        };
        // Which page it asks about, with nothing set; it asks no more.
        let settle = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(PATH_OPEN_DELAY_MS * 3));
            cx.run_until_parked();
            cx.update(|_, cx| {
                pane.update(cx, |p, _| {
                    p.terminal.clear_selection();
                    p.ask.take().map(|ask| ask.url().to_owned())
                })
            })
        };
        let (x, y) = ("https://github.com/x", "https://github.com/y");
        // A double-click: its first click waits, its second press drops that.
        click(x, 1, plain, (at, at), cx);
        click(x, 2, plain, (at, at), cx);
        assert_eq!(settle(cx), None, "a double-click opened the link");
        // A drag across part of it.
        click(x, 1, plain, (at, at + point(step * 6.0, px(0.0))), cx);
        assert_eq!(settle(cx), None, "a drag opened the link");
        // A program has the mouse: the plain click is its own, the modifier's opens.
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(b"\x1b[?1000h"));
        click(x, 1, plain, (at, at), cx);
        assert_eq!(settle(cx), None, "a click the program got opened the link");
        click(y, 1, forced, (at, at), cx);
        assert_eq!(settle(cx).as_deref(), Some(y), "the modifier's click did not open it");
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(b"\x1b[?1000l"));
        // One plain click.
        click(x, 1, plain, (at, at), cx);
        assert_eq!(settle(cx).as_deref(), Some(x), "one click did not open the link");
    }

    /// #556: a paste asked about first is the user's input again once written: an SSH login's
    /// guard knows only then whether it answered the login.
    #[gpui::test]
    fn a_paste_asked_about_is_typed_again_once_written(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let typed = Rc::new(Cell::new(0));
        let count = typed.clone();
        let _watch = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::Typed) {
                    count.set(count.get() + 1);
                }
            })
        });
        cx.update(|window, cx| pane.update(cx, |p, cx| p.paste_text("ls\npwd".into(), window, cx)));
        draw(cx);
        let asked = typed.get();
        // "Always paste": Cancel has the focus.
        cx.simulate_keystrokes("tab enter");
        let sent = cx.update(|_, cx| pane.read(cx).take_sent());
        assert!(sent.contains("pwd"), "{sent:?}");
        assert_eq!(typed.get(), asked + 1);
    }

    /// #286: the switch reads the pane's own screen. A draft in a composer that shows no stash gets
    /// Ctrl+S first, an empty composer only the clear; a draft beside a held stash, a dialog in the
    /// composer's place, Bash mode or no Claude at all get nothing typed.
    #[gpui::test]
    fn a_model_switch_types_only_what_the_screen_makes_safe(cx: &mut TestAppContext) {
        use trunkr_core::claude_models::SwitchInput;
        let (pane, cx) = pane_window(Mode::Off, cx);
        let switch = |screen: String, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let p = pane.read(cx);
                // On a cleared screen: ConPTY's own start may still paint it.
                p.terminal.feed_output(format!("\x1b[2J\x1b[H{screen}").as_bytes());
                p.terminal.take_sent();
                let switched = p.switch_model("opus");
                (switched, String::from_utf8(p.terminal.take_sent()).unwrap())
            })
        };
        // Claude Code 2.1.319's composer: the note row, the composer between two rules.
        let rule = "─".repeat(30);
        let claude = |note: &str, composer: &str| {
            format!("● ok\r\n\r\n{note:>40}\r\n{rule}\r\n{composer}\r\n{rule}\r\n  ⏵⏵ auto mode on")
        };
        let typed = |input| (true, model_switch_sequence("opus", input).unwrap());
        let stashed = typed(SwitchInput::Stash);
        assert!(stashed.1.starts_with('\u{13}'));
        assert_eq!(switch(claude("", "❯ my draft"), cx), stashed);
        assert_eq!(switch(claude("", "❯ tall7\r\n  tall8\r\n  tall9"), cx), stashed);
        let cleared = typed(SwitchInput::Clear);
        assert!(!cleared.1.contains('\u{13}'));
        assert_eq!(switch(claude("", "❯"), cx), cleared);
        assert_eq!(switch(claude("› stashed", "❯"), cx), cleared);
        let placeholder = claude("› stashed", "❯ Try \"fix lint errors\"");
        assert_eq!(switch(placeholder, cx), cleared);
        let nothing = (false, String::new());
        assert_eq!(switch(claude("› stashed", "❯ my draft"), cx), nothing);
        assert_eq!(switch(claude("› stashed", "❯\r\n  second line"), cx), nothing);
        assert_eq!(switch(claude("", "! echo leftover"), cx), nothing, "Bash mode");
        // The dialog's pick is indented: no composer, whatever is above it.
        let dialog =
            format!("\r\n{rule}\r\n   ❯ 1. Yes, switch to Sonnet 5.5\r\n     2. No, go back");
        assert_eq!(switch(dialog, cx), nothing);
        assert_eq!(switch("PS C:\\> ".into(), cx), nothing);
    }

    /// #510: a Markdown link whose label names another host asks before it opens; one whose label
    /// names its own host, or says nothing of a host, opens at once.
    #[gpui::test]
    fn a_link_whose_label_names_another_host_asks_first(cx: &mut TestAppContext) {
        let (_, cx) = pane_window(Mode::Off, cx);
        let dialogs = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
            })
        };
        let click = |label: &str, url: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| open_markdown_link(label, url, window, cx));
            cx.run_until_parked();
        };
        click("github.com", "https://github.com/login", cx);
        assert_eq!(cx.opened_url().as_deref(), Some("https://github.com/login"));
        click("the docs", "https://docs.example/", cx);
        assert_eq!(cx.opened_url().as_deref(), Some("https://docs.example/"));
        assert_eq!(dialogs(cx), 0);
        click("https://github.com/login", "https://evil.example/login", cx);
        assert_eq!(dialogs(cx), 1, "no question");
        assert_eq!(cx.opened_url().as_deref(), Some("https://docs.example/"), "opened at once");
    }

    /// The pane a restarted app shows for a terminal kept in a holder whose program printed
    /// `output` (#857): its terminal reads what an attach brings (the holder's paint), with Pulse
    /// on; its shell started a minute before. Once it took that, or after 2 s.
    fn restarted<'a>(
        output: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
        let theme = *trunkr_core::palette::ThemeId::default().terminal();
        let (wake, woken) = async_channel::bounded(1);
        let held = Terminal::printed(output.as_bytes().to_vec(), theme, wake).unwrap();
        // Closed once its output was read.
        while woken.recv_blocking().is_ok() {}
        let mut paint = Vec::new();
        held.attach(|bytes| {
            paint = bytes;
            Box::new(|_: &[u8]| true)
        });
        let (wake, woken) = async_channel::bounded(1);
        let terminal = Terminal::printed(paint, theme, wake).unwrap();
        let on = crate::pulse::PulseSettings(serde_json::json!({ "enabled": true }));
        cx.update(|cx| cx.set_global(on));
        let started = epoch_now_ms() - 60_000;
        let (pane, cx) = window_of(
            Shell { terminal, woken: Some(woken), started, ..Shell::idle() },
            Mode::Off,
            cx,
        );
        for _ in 0..100 {
            cx.executor().advance_clock(BATCH);
            cx.run_until_parked();
            if cx.update(|_, cx| pane.read(cx).pulse().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        (pane, cx)
    }

    /// The pane's status, once Claude Code's start report (a Ready, written after the pane's
    /// shell started) was there for it too.
    fn after_start_report(
        pane: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> Option<PulseInfo> {
        const READY: &str = r#"{"k":"ready","label":"Ready","model":"claude-opus-5-5"}"#;
        cx.update(|_, cx| {
            pane.update(cx, |pane, cx| {
                pane.take_start_report(pane.started + 1_000, READY, cx);
                pane.pulse().cloned()
            })
        })
    }

    /// The payload of a line of the hook's that says `state`.
    fn ours(state: &str) -> String {
        format!("{}{state}", trunkr_pulse::PULSE_PREFIX)
    }

    /// #857: WHEN Claude in a kept terminal waits for a permission and Trunkr is restarted THEN
    /// its pane shows that it needs input: at once where Claude Code says it too, else a moment
    /// later, and never Ready before.
    #[gpui::test]
    fn a_kept_claude_that_asks_shows_it_after_a_restart(cx: &mut TestAppContext) {
        let working = ours(r#"{"k":"shell","label":"Running","detail":"cargo test"}"#);
        let asks = ours(r#"{"k":"input","label":"Needs input","needsApproval":true}"#);
        let output = format!("\x1b]777;{working}\x07> cargo test\r\n\x1b]777;{asks}\x07Allow?\r\n");
        let asked = |shown: PulseInfo| (shown.status, shown.needs_approval);
        let waits = (trunkr_pulse::Status::Waiting, true);
        let (pane, cx) = restarted(&output, cx);
        assert!(after_start_report(&pane, cx).is_none_or(|shown| asked(shown) == waits));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(after_start_report(&pane, cx).map(asked), Some(waits));
    }

    #[gpui::test]
    fn a_kept_claude_that_says_it_is_blocked_shows_it_at_once(cx: &mut TestAppContext) {
        let asks = ours(r#"{"k":"input","label":"Needs input","needsApproval":true}"#);
        let output = format!("\x1b]777;{asks}\x07\x1b]7501;state=blocked\x1b\\Allow?\r\n");
        let (pane, cx) = restarted(&output, cx);
        let shown = after_start_report(&pane, cx).expect("no status");
        assert_eq!((shown.agent, shown.status), (Agent::Claude, trunkr_pulse::Status::Waiting));
    }

    /// #857: WHEN Claude in a kept terminal is working and Trunkr is restarted THEN its pane
    /// shows it working, not Ready.
    #[gpui::test]
    fn a_kept_claude_at_work_shows_working_after_a_restart(cx: &mut TestAppContext) {
        let working = ours(r#"{"k":"editing","label":"Editing","detail":"main.rs"}"#);
        let (pane, cx) = restarted(&format!("\x1b]777;{working}\x07"), cx);
        let shown = after_start_report(&pane, cx).expect("no status");
        assert_eq!(shown.status, trunkr_pulse::Status::Working, "{shown:?}");
    }

    /// #857: a kept terminal whose Claude session ended and where a new one waits at its prompt
    /// (which says nothing until its first prompt) shows Ready after a restart, from the start
    /// report, as before: the old session's end is not replayed over it.
    #[gpui::test]
    fn a_new_claude_at_its_prompt_shows_ready_after_a_restart(cx: &mut TestAppContext) {
        let ended = ours(r#"{"k":"idle","label":"Idle"}"#);
        let (pane, cx) = restarted(&format!("\x1b]777;{ended}\x07> claude\r\n"), cx);
        let shown = after_start_report(&pane, cx).expect("no status");
        assert_eq!(shown.key, Some(trunkr_pulse::Key::Ready), "{shown:?}");
    }

    /// #857: WHEN a program in a kept terminal reported its own status (OSC 7501) and Trunkr is
    /// restarted THEN its pane shows that status.
    #[gpui::test]
    fn a_kept_programs_own_status_shows_after_a_restart(cx: &mut TestAppContext) {
        let (pane, cx) = restarted("\x1b]7501;state=blocked\x1b\\", cx);
        let shown = cx.update(|_, cx| pane.read(cx).pulse().cloned()).expect("no status");
        let agent = trunkr_pulse::Agent::Program;
        assert_eq!((shown.agent, shown.status), (agent, trunkr_pulse::Status::Waiting));
    }

    /// #809: a pane whose connection to its holder drops while the program runs, and whose attach
    /// again fails, is not shown as ended (an SSH pane would start a second ssh): it tries again,
    /// and once an attach works it shows the program again.
    #[gpui::test]
    fn a_pane_whose_attach_again_fails_tries_again_and_never_ends(cx: &mut TestAppContext) {
        use crate::holders::tests::{
            ANSWER, ASK, break_attach, mend_attach, shell_on_a_holder, shows, soon,
        };
        let dir = tempfile::tempdir().unwrap();
        let (holders, hold, _reap) = shell_on_a_holder(dir.path());
        let (wake, woken) = async_channel::bounded(1);
        let theme = *trunkr_core::palette::ThemeId::default().terminal();
        let (terminal, on_holder) = hold.terminal(theme, wake, None).unwrap();
        let wakes = woken.clone();
        let shell =
            Shell { terminal, woken: Some(woken), on_holder: Some(on_holder), ..Shell::idle() };
        let (pane, cx) = window_of(shell, Mode::Off, cx);
        let exited = Rc::new(Cell::new(0));
        let count = exited.clone();
        let _watch = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::Exited) {
                    count.set(count.get() + 1);
                }
            })
        });
        let first = cx.update(|_, cx| pane.read(cx).terminal.clone());

        // Another attach takes the holder over, and the pane's attach again fails meanwhile: no
        // step of the pane's loop runs before the token is broken.
        let other = holders.attach("pane-1").expect("it runs");
        let sealed = break_attach(&holders, "pane-1");
        drop(other);
        assert!(soon(|| wakes.is_closed()), "the pane's connection ends");
        // Three tries at least, a gap apart.
        for _ in 0..3 {
            cx.run_until_parked();
            cx.executor().advance_clock(REATTACH_GAP);
        }
        assert_eq!(exited.get(), 0, "shown as ended while its program runs");
        assert!(holders.lost(&["pane-1".to_owned()]).is_empty(), "still the pane's holder");
        assert_eq!(holders.running(), 1);

        // The next try attaches: the pane shows its program again.
        mend_attach(&holders, "pane-1", sealed);
        let mut again = None;
        for _ in 0..20 {
            cx.executor().advance_clock(REATTACH_GAP);
            cx.run_until_parked();
            let now = cx.update(|_, cx| pane.read(cx).terminal.clone());
            if !Rc::ptr_eq(&now, &first) {
                again = Some(now);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let again = again.expect("it never attached again");
        again.input(ASK.as_bytes());
        assert!(soon(|| shows(&again, ANSWER)), "{:?}", again.screen_rows());
        assert_eq!(exited.get(), 0);
    }

    /// #893: a pane with 300 numbered lines of output, drawn, and where its grid starts, one
    /// cell's size and its rows.
    fn scrolled_output(
        pane: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (Point<Pixels>, Size<Pixels>, usize) {
        let lines: String = (0..300).map(|n| format!("line {n}\r\n")).collect();
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(lines.as_bytes()));
        draw(cx);
        cx.update(|_, cx| {
            let p = pane.read(cx);
            let placement = p.placement.get();
            (placement.origin, p.cell, usize::from(placement.grid.1))
        })
    }

    /// `steps` drag steps on the test's clock.
    fn drag_steps(steps: usize, cx: &mut VisualTestContext) {
        for _ in 0..steps {
            cx.executor().advance_clock(Duration::from_millis(DRAG_SCROLL_MS));
            cx.run_until_parked();
        }
    }

    fn offset_and_selection(
        pane: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (usize, String) {
        cx.update(|_, cx| {
            let t = &pane.read(cx).terminal;
            (t.display_offset(), t.selection_text().unwrap_or_default())
        })
    }

    /// #893: a drag above the pane's top edge (out of the window even) scrolls the view back and
    /// the selection grows with it; letting go stops the scrolling and copies it.
    #[gpui::test]
    fn a_drag_above_the_pane_scrolls_back_and_grows_the_selection(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, rows) = scrolled_output(&pane, cx);
        // On the last row but one: the selection reaches past every visible row.
        let last = rows as f32 - 1.5;
        let start = point(origin.x + cell.width * 0.2, origin.y + cell.height * last);
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        let above = point(start.x, px(-40.0));
        cx.simulate_mouse_move(above, MouseButton::Left, gpui::Modifiers::none());
        drag_steps(10, cx);
        let (offset, selected) = offset_and_selection(&pane, cx);
        assert!(offset >= 10, "the view did not scroll back: {offset}");
        assert!(selected.lines().count() > rows, "the selection did not grow: {selected:?}");
        cx.simulate_mouse_up(above, MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
        let stopped = offset_and_selection(&pane, cx);
        drag_steps(5, cx);
        assert_eq!(offset_and_selection(&pane, cx), stopped, "it scrolled on after the release");
        assert!(cx.update(|_, cx| pane.read(cx).drag_scroll.is_none()));
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some(stopped.1.as_str()), "not copied as before");
    }

    /// A drag over an empty part of the screen marks nothing and leaves the clipboard as it is.
    #[gpui::test]
    fn a_drag_over_nothing_copies_nothing(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, rows) = scrolled_output(&pane, cx);
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(b"\x1b[2J\x1b[Hword"));
        draw(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
        let copied = |from: f32, to: f32, cx: &mut VisualTestContext| {
            let at = |row| point(origin.x + cell.width * 0.2, origin.y + cell.height * row);
            let to = point(at(to).x + cell.width * 6.0, at(to).y);
            cx.simulate_mouse_down(at(from), MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::none());
            draw(cx);
            cx.read_from_clipboard().and_then(|c| c.text())
        };
        assert_eq!(copied(1.5, rows as f32 - 1.5, cx).as_deref(), Some("mine"));
        assert_eq!(copied(0.5, 0.5, cx).as_deref(), Some("word"));
    }

    /// #893: a drag past the top whose release never comes here (Alt+Tab with
    /// the button held, or let go over another app). The view does not scroll on while the window
    /// is in the back, and the drag is over: a held move once it is in front again scrolls
    /// nothing.
    #[gpui::test]
    fn a_drag_whose_release_is_lost_does_not_scroll_on(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, _) = scrolled_output(&pane, cx);
        let start = point(origin.x + cell.width * 0.2, origin.y + cell.height * 1.5);
        let above = point(start.x, px(-40.0));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(above, MouseButton::Left, gpui::Modifiers::none());
        drag_steps(2, cx);
        cx.deactivate_window();
        draw(cx);
        let behind = offset_and_selection(&pane, cx).0;
        assert!(behind > 0, "the drag did not scroll at all");
        drag_steps(10, cx);
        assert_eq!(offset_and_selection(&pane, cx).0, behind, "it scrolled on in the back");
        assert!(cx.update(|_, cx| pane.read(cx).drag_scroll.is_none()));
        assert!(cx.update(|_, cx| !pane.read(cx).selecting), "the drag did not end");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_mouse_move(above, MouseButton::Left, gpui::Modifiers::none());
        drag_steps(5, cx);
        assert_eq!(offset_and_selection(&pane, cx).0, behind, "the ended drag went on");
        cx.simulate_mouse_up(above, MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
    }

    /// #893: a pane that loses the keys mid-drag while its window stays
    /// in front (a tab switch with the button held, a tab an agent brings up) is not drawn any
    /// more and never hears the release: the drag ends, and nothing scrolls on unseen.
    #[gpui::test]
    fn a_drag_ends_when_the_pane_loses_the_keys(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, _) = scrolled_output(&pane, cx);
        let start = point(origin.x + cell.width * 0.2, origin.y + cell.height * 1.5);
        let above = point(start.x, px(-40.0));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(above, MouseButton::Left, gpui::Modifiers::none());
        drag_steps(2, cx);
        cx.update(|window, cx| window.blur(cx));
        draw(cx);
        let left = offset_and_selection(&pane, cx).0;
        assert!(left > 0, "the drag did not scroll at all");
        drag_steps(10, cx);
        assert_eq!(offset_and_selection(&pane, cx).0, left, "it scrolled on without the keys");
        assert!(cx.update(|_, cx| !pane.read(cx).selecting), "the drag did not end");
    }

    /// #893: a drag below the bottom edge scrolls towards the newest output, the selection
    /// growing with it.
    #[gpui::test]
    fn a_drag_below_the_pane_scrolls_towards_the_newest_output(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, rows) = scrolled_output(&pane, cx);
        cx.update(|_, cx| pane.read(cx).terminal.scroll(rows as i32 * 3));
        draw(cx);
        let back = offset_and_selection(&pane, cx).0;
        assert!(back > 0);
        let start = point(origin.x + cell.width * 0.2, origin.y + cell.height * 1.5);
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        let below = point(start.x, origin.y + cell.height * (rows as f32 + 0.5) + px(30.0));
        cx.simulate_mouse_move(below, MouseButton::Left, gpui::Modifiers::none());
        drag_steps(10, cx);
        let (offset, selected) = offset_and_selection(&pane, cx);
        assert!(offset < back, "the view did not scroll down: {offset} of {back}");
        assert!(selected.lines().count() > rows, "the selection did not grow: {selected:?}");
        cx.simulate_mouse_up(below, MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
    }

    /// #893: a drag out of the pane sideways follows the pointer's row and stops at the line's
    /// end, scrolling nothing.
    #[gpui::test]
    fn a_drag_out_sideways_follows_its_row_to_the_lines_end(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let (origin, cell, rows) = scrolled_output(&pane, cx);
        let row = rows / 2;
        let y = origin.y + cell.height * (row as f32 + 0.5);
        let start = point(origin.x + cell.width * 0.2, y);
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        let width = cx.update(|window, _| window.viewport_size().width);
        cx.simulate_mouse_move(
            point(width + px(80.0), y),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        drag_steps(5, cx);
        let (offset, selected) = offset_and_selection(&pane, cx);
        assert_eq!(offset, 0, "a sideways drag scrolled");
        let whole =
            cx.update(|_, cx| pane.read(cx).terminal.screen_rows()[row].trim_end().to_owned());
        assert_eq!(selected.trim_end(), whole, "not the whole row");
        cx.simulate_mouse_up(start, MouseButton::Left, gpui::Modifiers::none());
        draw(cx);
    }
}
