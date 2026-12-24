//! Customise (#981, flag `CUSTOMISE`): Settings' "Customise…" and Ctrl+K ask Claude Code in
//! `<data>/customise`, whose `CLAUDE.md` (`manifold_core::customise::guide`) points it at the
//! themes, layouts and mods guides. The user only describes what they want.
//!
//! It runs without a window, pane or terminal (#995): `claude -p` with JSON lines on its stdin and
//! stdout (`manifold_core::customise_run`), so no trust or start question comes. A drawer at the
//! right edge under the title bar shows the conversation: each question, the steps the agent
//! takes, its answer, and a field for the next question. Its theme and layout switches apply at
//! once, each with Undo; a mod it writes or changes waits for the user's Turn on here (#1020),
//! marked by the app from the looks taken while it ran, never by the agent; its No puts a mod it
//! changed back as it was (#1162). A mark that does not save ends it for the rest of the run, and
//! its record holds the mod at the next start (#1158).
//! Closed, the drawer leaves one line under the title bar while there is something to say; a
//! click opens it again.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Action, AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, Focusable,
    FontWeight, KeyDownEvent, Pixels, ScrollHandle, SharedString, StyledText, Subscription,
    TextRun, Window, actions, div, prelude::*, px, relative,
};
use manifold_config::atomic::write_atomic;
use manifold_core::agent_tools::Outcome;
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::customise::{self, FOLDER, GUIDE, NOT_INSTALLED};
use manifold_core::customise_run::{self, Conversation, Event, MCP_FILE, PANE, StepState, Undo};
use manifold_core::flags::Flags;
use manifold_core::markdown::{self, Block, Link, Rich};
use manifold_process::{self as process, Io, Running};
use manifold_ui::{
    Button, IconButton, IconKind, Pressed, ScrollArea, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, cut_text, hsla, mono_font, toast_refused, ui_font,
};
use schemars::JsonSchema;
use serde::Deserialize;

use super::Workspace;
use crate::agent_tools::ToolRequest;
use crate::window_chrome::TITLE_BAR_HEIGHT;

actions!(workspace, [OpenCustomise]);

/// Ctrl+K's prompt line (#986): `text` for the Customise agent.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct AskManifold {
    pub text: String,
}

/// The drawer's width.
const WIDTH: f32 = 380.0;
/// Its gap to the window's edges: a card of its own over the panes (#1035).
const INSET: f32 = 8.0;
/// Its slide in and out (#1035), at the set speed; at once with reduced motion.
const SLIDE_MS: u64 = 180;
/// How far it slides in from the right while it fades in.
const SLIDE_PX: f32 = 28.0;

/// Why no agent starts while the settings file did not read at the start (#1149).
const SETTINGS_UNREAD: &str = "the settings file did not read. Restart Manifold";

/// What an empty drawer offers to ask (#1035): a click sends it.
pub(super) const EXAMPLES: [&str; 3] =
    ["Make the tabs green", "A warmer theme", "Put the sidebar on the right"];

/// What the agent hears for a tool it does not have here.
pub(crate) const NOT_HERE: &str = "Not available here: in Customise only get_context, \
    preview_layout, duplicate, set_theme, set_layout and check_mod work. For anything else, say \
    that a pane of its own is the place.";

/// The drawer's line for mod `id` (named `name`) that waits for its Turn on: new, or changed
/// where it was there before (#1169).
fn waiting_line(id: &str, name: &str, cx: &App) -> String {
    let what = if crate::mods::customise_changed(cx, id) { "Changed" } else { "New" };
    format!("{what} mod: {name}")
}

/// What the drawer says beside a waiting mod's name of what its code reaches (#1171): a word
/// each, `None` for one that reaches nothing beyond drawing. The whole lines are its tooltip.
fn reach_said(lines: &[&str]) -> Option<String> {
    let words: Vec<&str> = lines
        .iter()
        .map(|line| match line {
            l if l.contains("network") => "network",
            l if l.contains("programs") => "programs",
            _ => "files",
        })
        .collect();
    (!words.is_empty()).then(|| format!("Reaches {}", words.join(", ")))
}

/// An agent for tests: what it answers each line it is sent.
#[cfg(test)]
pub(super) type Fake = std::sync::Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// The drawer and its agent (#995).
#[derive(Default)]
pub(super) struct Drawer {
    /// It is on screen.
    pub(super) open: bool,
    /// Closed, it still slides out (#1035).
    pub(super) closing: bool,
    /// Counts its slides in and out: each starts its own animation, and a slide out that a new
    /// one overtook does not end it.
    slides: u64,
    /// What was asked and what came of it, this run of the app.
    pub(super) talk: Conversation,
    /// The agent while it runs; it ends with the app, or on Start over.
    run: Option<Running>,
    /// Counts the runs: what one that ended still says is not the next one's.
    runs: u64,
    /// The mods' looks mark what they read as Customise's ([`Workspace::sync_marking`]).
    marking: bool,
    /// What guards the waiting mods' buttons, as a card's are guarded (#919).
    rows: Rc<WaitingRows>,
    field: Option<Entity<TextField>>,
    scroll: ScrollHandle,
    /// ✕ on the line under the title bar: hidden until the next question.
    line_hidden: bool,
    /// Claude Code is not there: the drawer says so in one line, and nothing runs.
    pub(super) missing: bool,
    _field: Option<Subscription>,
    /// In tests, the agent that runs instead of Claude Code.
    #[cfg(test)]
    pub(super) fake: Option<Fake>,
}

/// The waiting mods' rows as last drawn. A press within `ASK_GUARD` of any change of them was
/// aimed at what was there before: the rows are short and slide up when one goes, so all wait.
#[derive(Default)]
struct WaitingRows {
    /// Each row's mod and the hash of the code it shows.
    shown: RefCell<Vec<(String, String)>>,
    /// Where they lie.
    at: Cell<Option<Bounds<Pixels>>>,
    /// When they last changed or moved, or the window came to the front.
    since: Cell<Option<Instant>>,
}

impl WaitingRows {
    /// The rows wait again.
    fn wait(&self) {
        self.since.set(Some(Instant::now()));
    }

    /// The rows are drawn with `now`.
    fn draws(&self, now: Vec<(String, String)>) {
        if *self.shown.borrow() != now {
            *self.shown.borrow_mut() = now;
            self.wait();
        }
    }

    /// The rows lie at `at`: the drawer slid, or the window changed its size.
    fn lie(&self, at: Bounds<Pixels>) {
        if self.at.replace(Some(at)) != Some(at) {
            self.wait();
        }
    }

    /// Whether a press counts.
    fn settled(&self) -> bool {
        self.since.get().is_some_and(|since| since.elapsed() >= super::agent_asks::ASK_GUARD)
    }
}

/// The folders the Customise agent writes in besides its own: themes, layouts, the gallery's
/// `share` (#1026: where the guides say a shared entry goes), and the mods where they run.
/// `share` only where the gallery is on (#942).
pub(crate) fn folders(data: &Path, mods: bool, gallery: bool) -> Vec<PathBuf> {
    let mut dirs =
        vec![data.join(crate::theme_files::FOLDER), data.join(crate::layout_files::FOLDER)];
    if gallery {
        dirs.push(data.join(manifold_core::gallery::SHARE_DIR));
    }
    if mods {
        dirs.push(data.join(crate::mods::FOLDER));
    }
    dirs
}

/// Makes `<data>/customise` with this version's guide and the tools' config, and the folders it
/// names with theirs.
pub(crate) fn ensure(data: &Path, mods: bool) -> std::io::Result<PathBuf> {
    ensure_with(data, mods, Flags::this_build().gallery)
}

/// [`ensure`], the gallery's `share` folder and the guide's part on it only when `gallery`.
pub(crate) fn ensure_with(data: &Path, mods: bool, gallery: bool) -> std::io::Result<PathBuf> {
    let dir = data.join(FOLDER);
    // Claude Code works in it: never a link to a folder elsewhere.
    if fs::symlink_metadata(&dir).is_ok_and(|meta| !meta.is_dir()) {
        return Err(std::io::Error::other("not a folder"));
    }
    fs::create_dir_all(&dir)?;
    let guide = customise::guide(mods, gallery);
    for (name, text) in [(GUIDE, guide.as_str()), (MCP_FILE, manifold_core::agent_tools::MCP_JSON)]
    {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            // A new file in place: the agent works beside it, so never through a link of its.
            write_atomic(&path, text.as_bytes())?;
        }
    }
    crate::theme_files::ensure(&data.join(crate::theme_files::FOLDER))?;
    crate::layout_files::ensure(&data.join(crate::layout_files::FOLDER))?;
    if gallery {
        let share = data.join(manifold_core::gallery::SHARE_DIR);
        if fs::symlink_metadata(&share).is_ok_and(|meta| !meta.is_dir()) {
            return Err(std::io::Error::other("share is not a folder"));
        }
        fs::create_dir_all(&share)?;
    }
    if mods {
        crate::mods::ensure(&data.join(crate::mods::FOLDER))?;
    }
    Ok(dir)
}

/// Where Claude Code is: on this process's `PATH`, or, on Linux and macOS, in a folder its
/// installers use, which the app started from the desktop may not have on its `PATH`.
pub(crate) fn claude_path() -> Option<PathBuf> {
    let path = std::env::var("PATH").unwrap_or_default();
    if let Some(found) = customise::locate(&path, cfg!(windows), Path::is_file) {
        return Some(found);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    if cfg!(windows) || home.is_empty() {
        return None;
    }
    customise::locate(&customise::usual_folders(&home), false, Path::is_file)
}

/// Whether Claude Code is there, as [`claude_path`] finds it.
pub(crate) fn claude_here() -> bool {
    claude_path().is_some()
}

impl Workspace {
    /// "Customise…": the drawer, its field ready for a question. Without Claude Code, one short
    /// line and no drawer.
    pub(super) fn open_customise(
        &mut self,
        _: &OpenCustomise,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().customise {
            return;
        }
        let found = self.claude_found();
        self.customise(found, window, cx);
    }

    /// The drawer, with `found` saying whether Claude Code is there: without, it says so in one
    /// line.
    pub(super) fn customise(&mut self, found: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.customise.missing = !found;
        let field = self.drawer_field(window, cx);
        if !self.customise.open {
            self.customise.slides += 1;
            self.customise.closing = false;
            // Its rows come up under the pointer.
            self.customise.rows.wait();
        }
        self.customise.open = true;
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    /// Ctrl+K's prompt line: `text` to the Customise agent.
    pub(super) fn ask_manifold(
        &mut self,
        action: &AskManifold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().customise {
            return;
        }
        let found = self.claude_found();
        self.ask(&action.text, found, window, cx);
    }

    /// `text` to the Customise agent, with `found` whether Claude Code is there: the drawer
    /// opens with it, and the agent starts for it unless it runs.
    pub(super) fn ask(
        &mut self,
        text: &str,
        found: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.customise(found, window, cx);
        if !found {
            return;
        }
        self.customise.line_hidden = false;
        // One asked while another works waits for its answer (`Conversation::take`).
        if let Some(question) = self.customise.talk.ask(text) {
            if self.customise.run.is_none()
                && let Err(why) = self.start_customise(cx)
            {
                self.customise.talk.ended(&format!("Not started: {why}"));
            }
            // Marking on before the agent has the question.
            self.sync_marking(cx);
            if let Some(run) = &self.customise.run {
                run.send(customise_run::user_line(&question));
            }
        }
        self.customise.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Whether Claude Code is there; in a test with an agent of its own, that one is.
    fn claude_found(&self) -> bool {
        #[cfg(test)]
        if self.customise.fake.is_some() {
            return true;
        }
        claude_here()
    }

    /// Starts the agent in `<data>/customise`, its output read into the conversation.
    fn start_customise(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        // #1149: what it writes would be marked in memory only, so after a restart that reads
        // the settings again its mods would run as the user's own, without the drawer's yes.
        if crate::mods::settings_unread(cx) {
            return Err(SETTINGS_UNREAD.into());
        }
        // #1158: none while a mark of what it wrote did not save, nor without its record.
        crate::mods::customise_record(cx)?;
        let data = crate::config::data_dir(cx).ok_or("no data folder")?;
        // Only a run that keeps the mods marks what it writes there (#1158): one that does not own
        // the data folder gives it no mods folder.
        let mods = Flags::this_build().mods && cx.has_global::<crate::mods::Mods>();
        let dir = ensure(&data, mods).map_err(|e| format!("its folder: {e}"))?;
        let run = self.spawn_customise(&data, &dir, mods)?;
        if let Some(pid) = run.pid() {
            // Only it and what it starts may call Manifold's tools as the drawer (#503).
            self.launcher.bind_pane(PANE, pid);
        }
        self.customise.runs += 1;
        let runs = self.customise.runs;
        let events = run.events.clone();
        self.customise.run = Some(run);
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let batch = process::batch(first, &events);
                let heard = this.update(cx, |ws, cx| ws.customise_heard(runs, batch, cx));
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    #[cfg(not(test))]
    fn spawn_customise(&self, data: &Path, dir: &Path, mods: bool) -> Result<Running, String> {
        self.spawn_claude(data, dir, mods)
    }

    #[cfg(test)]
    fn spawn_customise(&self, data: &Path, dir: &Path, mods: bool) -> Result<Running, String> {
        match self.customise.fake.clone() {
            Some(fake) => process::scripted(move |line| fake(line)).map_err(|e| e.to_string()),
            None => self.spawn_claude(data, dir, mods),
        }
    }

    /// Claude Code, headless, in `dir`: edits only in its own folder and the ones the guide names.
    fn spawn_claude(&self, data: &Path, dir: &Path, mods: bool) -> Result<Running, String> {
        let program = claude_path().ok_or(NOT_INSTALLED)?;
        let folders = folders(data, mods, Flags::this_build().gallery);
        let dirs: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
        let guide = dir.join(GUIDE);
        let args = customise_run::args(&dirs, &dir.join(MCP_FILE), &guide);
        let launch = process::Launch { program, args };
        let env = self.launcher.customise_env();
        process::spawn(&launch, dir, &env).map_err(|e| e.to_string())
    }

    /// What run `runs` of the agent said: its lines into the conversation, and its end.
    fn customise_heard(&mut self, runs: u64, batch: Vec<Io>, cx: &mut Context<Self>) {
        if runs != self.customise.runs {
            return;
        }
        let data = crate::config::data_dir(cx).unwrap_or_default();
        for io in batch {
            match io {
                Io::Line(line) => {
                    for event in customise_run::read_line(&line, &data) {
                        // #1034: signed out, this agent goes; one started after the sign-in
                        // takes the next question, so nothing waits on this one.
                        if event == Event::SignedOut {
                            self.end_customise(cx);
                            self.customise.talk.ended(customise_run::SIGNED_OUT);
                            break;
                        }
                        // A step while no turn works (a CLI that ended a turn early): what it
                        // wrote is marked now and the grace opens again, so no mod of it runs
                        // without its yes.
                        if matches!(event, Event::Step { .. } | Event::StepDone { .. })
                            && !self.customise.talk.working()
                        {
                            // Its record as well as it can (#1158): the write is there already.
                            // An error is not acted on here: the agent works on until its next
                            // question is refused, and what it wrote is marked all the same. Only
                            // a write whose record and mark both fail stays open, and then
                            // nothing could be saved anyway.
                            let _ = crate::mods::customise_record(cx);
                            crate::mods::customise_started(cx);
                            crate::mods::customise_ended(cx);
                        }
                        let next = self.customise.talk.take(event);
                        if let (Some(next), Some(run)) = (next, &self.customise.run) {
                            run.send(customise_run::user_line(&next));
                        }
                    }
                    if self.customise.run.is_none() {
                        break;
                    }
                }
                Io::Exited(why) => {
                    self.customise.run = None;
                    self.launcher.ssh_ended(PANE);
                    let why = if customise_run::is_sign_in_error(&why) {
                        customise_run::SIGNED_OUT.to_owned()
                    } else {
                        format!("It stopped: {why}")
                    };
                    self.customise.talk.ended(&why);
                }
            }
        }
        self.sync_marking(cx);
        self.customise.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// What the agent writes into the mods folder while it answers waits for the user's yes here
    /// (#1020). Between answers it acts on nothing, so the mods the user or a pane's agent writes
    /// then run at once.
    /// Its record goes to disk first (#1158): without one, or while a mark did not save, the
    /// agent ends and hears nothing.
    fn sync_marking(&mut self, cx: &mut App) {
        let now = self.customise.run.is_some() && self.customise.talk.working();
        if now == self.customise.marking {
            return;
        }
        if now && let Err(why) = crate::mods::customise_record(cx) {
            self.end_customise(cx);
            self.customise.talk.ended(&format!("Not started: {why}"));
            return;
        }
        self.customise.marking = now;
        if now {
            crate::mods::customise_started(cx);
        } else {
            crate::mods::customise_ended(cx);
        }
    }

    /// A mark of what Customise wrote did not save (#1158): its agent ends, and the question it
    /// works on says why. No other starts in this run ([`crate::mods::customise_record`]).
    pub(super) fn stop_unmarked_customise(&mut self, cx: &mut App) {
        if self.customise.run.is_some() && crate::mods::marks_unsaved(cx) {
            self.end_customise(cx);
            self.customise.talk.ended(&format!("Stopped: {}", crate::mods::NOT_MARKED));
        }
    }

    /// Start over: the agent ends, the conversation goes, and the next question starts afresh.
    fn customise_over(&mut self, cx: &mut Context<Self>) {
        self.end_customise(cx);
        self.customise.talk = Conversation::default();
        cx.notify();
    }

    /// The agent ends (Start over, the quit): its token answers nothing any more.
    pub(super) fn end_customise(&mut self, cx: &mut App) {
        if self.customise.run.take().is_some() {
            self.customise.runs += 1;
            self.launcher.ssh_ended(PANE);
        }
        self.sync_marking(cx);
    }

    /// The title bar's button (#1035): the drawer opens, or closes while it is open.
    pub(super) fn toggle_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.customise.open {
            self.close_drawer(window, cx);
        } else {
            let found = self.claude_found();
            self.customise(found, window, cx);
        }
    }

    /// The drawer closes, sliding out; the keys go back to what is in front.
    pub(super) fn close_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.customise.open {
            return;
        }
        self.customise.open = false;
        self.customise.slides += 1;
        let ms = manifold_ui::motion::ms(cx, SLIDE_MS);
        self.customise.closing = ms > 0;
        if ms > 0 {
            let slides = self.customise.slides;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(ms)).await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.customise.slides == slides {
                        ws.customise.closing = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if self.panes_in_front() {
            self.activate(self.active, window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// The drawer's field, made once: Enter asks what it holds.
    fn drawer_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextField> {
        if let Some(field) = &self.customise.field {
            return field.clone();
        }
        let opts = TextFieldOptions {
            placeholder: "Describe a change\u{2026}".into(),
            ..TextFieldOptions::default()
        };
        let field = cx.new(|cx| TextField::new(opts, cx));
        let sub = cx.subscribe_in(&field, window, |this, field, event, window, cx| {
            if !matches!(event, TextFieldEvent::Submit) {
                return;
            }
            let text = field.read(cx).text(cx).to_string();
            if text.trim().is_empty() {
                return;
            }
            let found = this.claude_found();
            // Without Claude Code nothing is asked: what was typed stays for later.
            if found {
                field.update(cx, |f, cx| f.set_text("", cx));
            }
            this.ask(&text, found, window, cx);
        });
        self.customise.field = Some(field.clone());
        self.customise._field = Some(sub);
        field
    }

    /// A call of the Customise agent (#995): its few tools, answered at once, no card. A theme
    /// or layout switch applies now and puts its Undo into the drawer.
    pub(super) fn customise_tool(
        &mut self,
        request: ToolRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = request.reply().clone();
        let outcome = match request {
            ToolRequest::GetContext { .. } => Outcome::ok(self.customise_context(cx)),
            ToolRequest::PreviewLayout { layout, size, .. } => {
                // A file saved a moment ago, as saved: the watch looks once a second.
                crate::layout_files::look_now(cx);
                self.preview_layout(layout, size, window, cx)
            }
            ToolRequest::SetTheme { theme, .. } => self.customise_theme(&theme, cx),
            ToolRequest::Duplicate { what, .. } => super::agent_asks::duplicate_tool(&what, cx),
            ToolRequest::SetLayout { workspace: true, .. } => {
                Outcome::error("Not set: Customise has no workspace. Leave out `workspace`.")
            }
            ToolRequest::SetLayout { layout, .. } => {
                crate::layout_files::look_now(cx);
                self.customise_layout(&layout, cx)
            }
            // The guide asks for it after every mod (#1170): answered as in a pane, no card.
            ToolRequest::CheckMod { id, .. } => {
                self.launcher.tool_answered(PANE);
                return self.check_mod(id, reply, cx);
            }
            _ => Outcome::error(NOT_HERE),
        };
        self.launcher.tool_answered(PANE);
        let _ = reply.try_send(outcome);
    }

    /// `get_context` for the Customise agent: what is in use, and what there is to switch to.
    fn customise_context(&self, cx: &App) -> String {
        let themes = cx.try_global::<crate::theme_files::ThemeFiles>();
        let themes: Vec<String> =
            themes.map(|f| f.look.good.keys().cloned().collect()).unwrap_or_default();
        let layouts = cx.try_global::<crate::layout_files::LayoutFiles>();
        let layouts: Vec<String> =
            layouts.map(|f| f.look.good.keys().cloned().collect()).unwrap_or_default();
        serde_json::json!({
            "theme": crate::theme_files::in_use(cx),
            "layout": crate::layout_files::in_use(cx),
            "themes": themes,
            "layouts": layouts,
        })
        .to_string()
    }

    /// `set_theme` for the Customise agent: switched now, with Undo in the drawer.
    fn customise_theme(&mut self, id: &str, cx: &mut Context<Self>) -> Outcome {
        let before = crate::theme_files::in_use(cx);
        let switched = self.theme_choice(id, cx).and_then(|name| {
            let said = self.switch_theme(id, &name, cx)?;
            Ok((said, if id.is_empty() { "built-in".to_owned() } else { name }))
        });
        match switched {
            Ok((said, name)) => {
                self.customise.talk.switched(format!("Theme: {name}"), Undo::Theme(before));
                cx.notify();
                Outcome::ok(format!("Switched: {said} The user can undo it in the drawer."))
            }
            Err(why) => Outcome::error(why),
        }
    }

    /// `set_layout` for the Customise agent: switched now, with Undo in the drawer.
    fn customise_layout(&mut self, id: &str, cx: &mut Context<Self>) -> Outcome {
        let before = crate::layout_files::in_use(cx);
        let switched = self.layout_choice(id, cx).and_then(|name| {
            let said = self.switch_layout(id, &name, cx)?;
            Ok((said, name))
        });
        match switched {
            Ok((said, name)) => {
                self.customise.talk.switched(format!("Layout: {name}"), Undo::Layout(before));
                cx.notify();
                Outcome::ok(format!("Switched: {said} The user can undo it in the drawer."))
            }
            Err(why) => Outcome::error(why),
        }
    }

    /// Undo of turn `turn`'s step `step`: what was in use before it comes back.
    fn customise_undo(
        &mut self,
        turn: usize,
        step: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(undo) = self.customise.talk.take_undo(turn, step) else { return };
        let back = match &undo {
            Undo::Theme(id) => {
                let id = id.clone().unwrap_or_default();
                let name = self.theme_choice(&id, cx);
                name.and_then(|name| self.switch_theme(&id, &name, cx))
            }
            Undo::Layout(id) => {
                let id = id.clone().unwrap_or_default();
                let name = self.layout_choice(&id, cx);
                name.and_then(|name| self.switch_layout(&id, &name, cx))
            }
        };
        let talk = &mut self.customise.talk;
        let step = &mut talk.turns[turn].steps[step];
        match back {
            Ok(_) => {
                let told = format!("The user undid \"{}\": what was before is back.", step.text);
                step.text = format!("{} \u{2014} undone", step.text);
                talk.tell(told);
            }
            Err(why) => {
                // Nothing changed: it can be tried again.
                step.undo = Some(undo);
                toast_refused(window, cx, why);
            }
        }
        cx.notify();
    }

    /// How much of the window's right the open drawer keeps for itself (#1172): the panes and the
    /// sidebar go beside it, so what Customise changes there shows while it is open.
    pub(super) fn drawer_room(&self) -> f32 {
        if self.customise.open { WIDTH + INSET } else { 0.0 }
    }

    /// The drawer at the right edge under the title bar (#995), while it is open.
    pub(super) fn render_drawer(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.customise.open;
        if !open && !self.customise.closing {
            return None;
        }
        let field = self.customise.field.clone()?;
        let over = IconButton::new("drawer-over", IconKind::Header, "\u{21BB}")
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.customise_over(cx)));
        let close = IconButton::new("drawer-close", IconKind::Header, "\u{2715}")
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.close_drawer(window, cx)));
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(34.0))
            .px(px(12.0))
            .border_b_1()
            .border_color(hsla(t.border))
            .child(crate::icons::icon(crate::icons::CLAUDE, 14.0).text_color(hsla(t.accent)))
            .child(div().flex_1().text_color(hsla(t.text)).child("Ask Manifold"))
            .when(!self.customise.talk.turns.is_empty(), |d| {
                d.child(Tip::new("drawer-over-tip", "Start over", over))
            })
            .child(Tip::new("drawer-close-tip", "Close (Esc)", close));
        let mut list = ScrollArea::new("drawer-list", &self.customise.scroll).padding(0.0, 12.0);
        if self.customise.missing {
            list = list.child(div().p(px(12.0)).text_color(hsla(t.danger)).child(NOT_INSTALLED));
        } else if self.customise.talk.turns.is_empty() {
            list = list.child(self.render_examples(t, cx));
        }
        for (ti, turn) in self.customise.talk.turns.iter().enumerate() {
            list = list.child(self.render_turn(ti, turn, t, cx));
        }
        let foot = div().flex_none().p(px(10.0)).border_t_1().border_color(hsla(t.border));
        // In the foot, never scrolled away: a yes there always comes with its mod's name on screen.
        // Its Turn on comes with the agent's answer, after its checks (#1169).
        let waiting = if self.customise.talk.working() {
            Vec::new()
        } else {
            crate::mods::waiting_in_drawer(cx)
        };
        let rows = self.customise.rows.clone();
        rows.draws(waiting.iter().map(|(id, _, hash)| (id.clone(), hash.clone())).collect());
        let foot = foot.when(!waiting.is_empty(), |foot| {
            let probe = gpui::canvas(move |at, _, _| rows.lie(at), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full();
            let waiting = waiting.into_iter();
            let rows =
                waiting.map(|(id, name, hash)| self.render_waiting_mod(id, name, hash, t, cx));
            foot.child(div().relative().children(rows).child(probe))
        });
        // A card of its own (#1035): off the window's edges, its corners, border and shadow.
        let drawer = div()
            .id("customise-drawer")
            .debug_selector(|| "customise-drawer".into())
            .absolute()
            .top(px(TITLE_BAR_HEIGHT + INSET))
            .right(px(INSET))
            .bottom(px(INSET))
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.bg_elev))
            .rounded(manifold_ui::rpx(12.0))
            .border_1()
            .border_color(hsla(t.border))
            .shadow_lg()
            .occlude()
            .text_size(px(tokens::UI_FONT_SM))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_drawer(window, cx);
                }
            }))
            .child(head)
            .child(div().flex_1().min_h(px(0.0)).child(list))
            .child(foot.child(field))
            // Sliding out, it takes no click: the keys are already back with what is in front.
            .when(!open, |d| d.child(div().absolute().inset_0().occlude()));
        // It slides in from the right as it fades in, and out the same way (#1035).
        let id = SharedString::from(format!("drawer-slide-{}", self.customise.slides));
        let slide =
            manifold_ui::motion::animation(cx, SLIDE_MS, manifold_ui::motion::Curve::EASE_OUT);
        let drawer = drawer.with_animation(id, slide, move |el, d| {
            let d = if open { d } else { 1.0 - d };
            el.opacity(d).right(px(INSET - SLIDE_PX * (1.0 - d)))
        });
        Some(drawer.into_any_element())
    }

    /// The window came to the front: the press that did it was aimed at a window, not at a row.
    pub(super) fn waiting_mods_wait(&self) {
        self.customise.rows.wait();
    }

    /// A press on waiting mod `id`'s Turn on (`yes`) or No, for its code of `hash`. While the
    /// window is not in front, or too soon after the rows changed or moved: nothing, as on a
    /// card ([`Self::press_mod`]).
    fn press_waiting_mod(
        &mut self,
        id: &str,
        hash: &str,
        yes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active() || !self.customise.rows.settled() {
            return;
        }
        // No puts back what it was before Customise changed it (#1162), or says why it is off.
        let done = if yes {
            crate::mods::turn_on_customised(cx, id, hash)
        } else {
            crate::mods::refuse_customised(cx, id)
        };
        if let Err(why) = done {
            toast_refused(window, cx, why);
        }
        cx.notify();
    }

    /// A mod the agent wrote or changed (#1020): its name, No and Turn on.
    fn render_waiting_mod(
        &self,
        id: String,
        name: String,
        hash: String,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |label: &'static str, yes: bool, cx: &mut Context<Self>| {
            let key = SharedString::from(format!("drawer-mod-{id}-{label}"));
            let (of, hash) = (id.clone(), hash.clone());
            let variant = if yes {
                manifold_ui::ButtonVariant::Primary
            } else {
                manifold_ui::ButtonVariant::Standard
            };
            let button = Button::new(gpui::ElementId::Name(key.clone()), label)
                .variant(variant)
                .size(Size::Compact)
                .on_press(cx.listener(move |ws, _: &Pressed, window, cx| {
                    ws.press_waiting_mod(&of, &hash, yes, window, cx)
                }));
            div().debug_selector(move || key.to_string()).child(button)
        };
        // Said before the yes, as Settings says it (#1171).
        let lines = crate::mods::reach_of(cx, &id, &hash);
        let reach = reach_said(&lines).map(|said| {
            let word = div().flex_none().text_color(hsla(t.warning)).child(said);
            Tip::new(format!("drawer-mod-reach-{id}"), lines.join("\n"), word)
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .mb(px(8.0))
            .child(div().flex_1().min_w(px(0.0)).text_color(hsla(t.text)).child(cut_text(
                gpui::ElementId::Name(format!("drawer-mod-name-{id}").into()),
                waiting_line(&id, &name, cx),
            )))
            .children(reach)
            .child(button("No", false, cx))
            .child(button("Turn on", true, cx))
            .into_any_element()
    }

    /// An empty drawer: what it is for, and asks to start from, each sent on a click.
    fn render_examples(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let chips = EXAMPLES.into_iter().enumerate().map(|(i, text)| {
            let id = SharedString::from(format!("drawer-example-{i}"));
            let selector = id.to_string();
            let chip = div()
                .id(id.clone())
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(px(8.0))
                .h(px(28.0))
                .px(px(10.0))
                .rounded(manifold_ui::rpx(8.0))
                .border_1()
                .border_color(hsla(t.border))
                .cursor_pointer()
                .text_color(hsla(t.text_dim))
                .child(div().flex_1().min_w(px(0.0)).child(text))
                .child(div().flex_none().text_color(hsla(t.text_faint)).child("\u{21B5}"))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let found = this.claude_found();
                    this.ask(text, found, window, cx);
                }));
            manifold_ui::hovering(id, chip, manifold_ui::HoverLook::bg(t.bg_elev, t.hover))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(12.0))
            .child(
                div()
                    .pb(px(4.0))
                    .text_color(hsla(t.text_dim))
                    .child("Say how Manifold should look or be arranged."),
            )
            .children(chips)
            .into_any_element()
    }

    /// A question in the drawer, its steps and its answer.
    fn render_turn(
        &self,
        ti: usize,
        turn: &customise_run::Turn,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let question = div()
            .mx(px(12.0))
            .mt(px(12.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(manifold_ui::rpx(8.0))
            .bg(hsla(t.bg_active))
            .text_color(hsla(t.text))
            .child(turn.question.clone());
        let mut col = div().flex().flex_col().gap(px(4.0)).child(question);
        for (si, step) in turn.steps.iter().enumerate() {
            let id = |what: &str| SharedString::from(format!("drawer-{what}-{ti}-{si}"));
            let mark = match step.state {
                StepState::Running => {
                    manifold_ui::motion::spinner(id("spin"), 11.0, hsla(t.accent), cx)
                        .into_any_element()
                }
                StepState::Done => {
                    div().text_color(hsla(t.added)).child("\u{2713}").into_any_element()
                }
                StepState::Failed => {
                    div().text_color(hsla(t.danger)).child("\u{2715}").into_any_element()
                }
            };
            let undo = step.undo.is_some().then(|| {
                Button::new(id("undo"), "Undo").size(Size::Compact).on_press(cx.listener(
                    move |this, _: &Pressed, window, cx| this.customise_undo(ti, si, window, cx),
                ))
            });
            let row = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_h(px(22.0))
                .px(px(14.0))
                .child(div().flex_none().w(px(12.0)).child(mark))
                .child(
                    cut_text(id("text"), step.text.clone()).flex_1().text_color(hsla(t.text_dim)),
                )
                .children(undo);
            col = col.child(row);
        }
        let said = || div().px(px(14.0)).pt(px(4.0));
        let answer = match &turn.answer {
            Some(answer) if turn.failed => {
                Some(said().text_color(hsla(t.danger)).child(answer.clone()))
            }
            // Formatted (#1172): its Markdown without the asterisks.
            Some(answer) => {
                let blocks = markdown::parse(answer);
                let body = markdown_body(ti, &blocks, t);
                Some(said().text_color(hsla(t.text)).child(body))
            }
            None if turn.steps.iter().all(|s| s.state != StepState::Running) => {
                // One that waits for the answer before it has not gone to the agent yet.
                let what = if turn.sent { "Working\u{2026}" } else { "Waiting\u{2026}" };
                Some(div().px(px(14.0)).text_color(hsla(t.text_dim)).child(what))
            }
            None => None,
        };
        col.children(answer).into_any_element()
    }

    /// The line under the title bar (#986) while the drawer is closed: the step the agent is on,
    /// or its last answer's last sentence; a click opens the drawer, ✕ hides it until the next
    /// question.
    pub(super) fn render_answer_line(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.customise.open || self.customise.line_hidden {
            return None;
        }
        let working = self.customise.talk.working();
        // A mod that waits for its yes here says so first, after a restart too (#1020).
        let waits = crate::mods::waiting_in_drawer(cx).into_iter().next();
        let said = match waits {
            Some((id, name, _)) if !working => waiting_line(&id, &name, cx),
            _ => self.customise.talk.line()?,
        };
        let mark = if working {
            manifold_ui::motion::spinner("answer-ring", 12.0, hsla(t.accent), cx).into_any_element()
        } else {
            crate::icons::icon(crate::icons::CLAUDE, 13.0)
                .text_color(hsla(t.accent))
                .into_any_element()
        };
        let line = div()
            .id("answer-line")
            .debug_selector(|| "answer-line".into())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(px(8.0))
            .h_full()
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                let found = this.claude_found();
                this.customise(found, window, cx);
            }))
            .child(mark)
            .child(cut_text("answer-text", said).text_color(hsla(t.text_dim)));
        let hide = IconButton::new("answer-hide", IconKind::Header, "\u{2715}").on_press(
            cx.listener(|this, _: &Pressed, _, cx| {
                this.customise.line_hidden = true;
                cx.notify();
            }),
        );
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(26.0))
            .px(px(12.0))
            .bg(hsla(t.bg))
            .border_b_1()
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_SM))
            .child(Tip::new("answer-tip", "Open Customise", line).flex_1().min_w(px(0.0)))
            .child(Tip::new("answer-hide-tip", "Hide", hide));
        Some(row.into_any_element())
    }
}

/// The agent's answer as Markdown (the Memory preview's subset), its links to the browser.
fn markdown_body(i: usize, blocks: &[Block], t: &ChromeTheme) -> gpui::Stateful<Div> {
    // The ids below nest under the entry's, a list's items under the list's.
    div()
        .id(("agent-md-body", i))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .line_height(relative(1.45))
        .children(blocks.iter().enumerate().map(|(id, b)| {
            match b {
                Block::Heading { text: r, .. } => {
                    div().font_weight(FontWeight::BOLD).child(rich(id, r, t)).into_any_element()
                }
                Block::Para(r) => div().child(rich(id, r, t)).into_any_element(),
                Block::List { ordered, items } => div()
                    .id(("agent-md-list", id))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pl(px(6.0))
                    .children(items.iter().enumerate().map(|(k, item)| {
                        let marker =
                            if *ordered { format!("{}.", k + 1) } else { "\u{2022}".into() };
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(div().flex_none().min_w(px(14.0)).child(marker))
                            .child(div().flex_1().min_w(px(0.0)).child(rich(k, item, t)))
                    }))
                    .into_any_element(),
                Block::Quote(r) => div()
                    .pl(px(10.0))
                    .border_l_2()
                    .border_color(hsla(t.border))
                    .text_color(hsla(t.text_dim))
                    .child(rich(id, r, t))
                    .into_any_element(),
                Block::Rule => div().h(px(1.0)).bg(hsla(t.border)).into_any_element(),
                Block::Code(code) => div()
                    .id(("agent-md-code", id))
                    .overflow_x_scroll()
                    .p(px(8.0))
                    .rounded(manifold_ui::rpx(4.0))
                    .bg(hsla(t.bg_elev))
                    .font_family(mono_font())
                    .text_size(px(tokens::UI_FONT_XS))
                    .whitespace_nowrap()
                    .children(code.lines().map(|l| div().child(l.to_owned())))
                    .into_any_element(),
            }
        }))
}

/// One block's styled text: bold, italic, code in the monospace font, links in the accent, their
/// target in a tooltip, and to the system's browser on a click (http(s) only; asked first when
/// the label names another host).
fn rich(id: usize, r: &Rich, t: &ChromeTheme) -> AnyElement {
    let mut clicks: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let runs = r
        .runs
        .iter()
        .map(|run| {
            let mut font = gpui::font(if run.code { mono_font() } else { ui_font() });
            if run.bold {
                font.weight = FontWeight::BOLD;
            }
            if run.italic {
                font.style = gpui::FontStyle::Italic;
            }
            let colour = match &run.link {
                Some(Link::Url(url)) => {
                    match clicks.last_mut() {
                        // One link's runs (a bold word in its label) act as one.
                        Some((range, last)) if last == url && range.end == run.range.start => {
                            range.end = run.range.end;
                        }
                        _ => clicks.push((run.range.clone(), url.clone())),
                    }
                    t.accent
                }
                _ if run.code => t.text_dim,
                _ => t.text,
            };
            TextRun {
                len: run.range.len(),
                font,
                color: hsla(colour),
                background_color: run.code.then(|| hsla(t.bg_elev)),
                underline: None,
                strikethrough: None,
            }
        })
        .collect();
    let styled = StyledText::new(r.text.clone()).with_runs(runs);
    if clicks.is_empty() {
        return styled.into_any_element();
    }
    let target = |url: &String| Some(SharedString::from(url.trim().to_owned()));
    let links = clicks.iter().map(|(range, url)| (range.clone(), target(url))).collect();
    let text = r.text.clone();
    manifold_ui::link_text(("agent-md", id), styled, links, move |n, window, cx| {
        if let Some((range, url)) = clicks.get(n) {
            let label = text.get(range.clone()).unwrap_or_default();
            crate::pane::open_markdown_link(label, url, window, cx);
        }
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Focusable, TestAppContext, VisualTestContext};
    use manifold_core::customise::{FOLDER, GUIDE, Mode};
    use manifold_core::customise_run::{self, MCP_FILE, PANE, StepState};
    use serde_json::json;

    use super::super::Workspace;
    use super::super::agent_asks::ASK_GUARD;
    use super::super::tearoff::tests::setup;
    use super::{AskManifold, Fake, NOT_HERE, reach_said};
    use crate::agent_tools::ToolRequest;
    use crate::config::AppConfig;
    use manifold_core::agent_tools::Outcome;

    /// The workspace of [`setup`] over a config in `dir`, so it has a data folder, with `fake`
    /// as its Customise agent.
    fn with_data<'a>(
        dir: &std::path::Path,
        fake: Option<Fake>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| {
            cx.set_global(AppConfig(crate::config::load_isolated(dir)));
            view.update(cx, |ws, _| ws.customise.fake = fake);
        });
        (view, cx)
    }

    /// An agent that answers each question as Claude Code's JSON lines would: it writes a theme
    /// file and says `answer`.
    fn agent(answer: &'static str) -> Fake {
        std::sync::Arc::new(move |line: &str| {
            let asked: serde_json::Value = serde_json::from_str(line).unwrap();
            let text = asked["message"]["content"][0]["text"].as_str().unwrap().to_owned();
            vec![
                json!({"type": "system", "subtype": "init"}).to_string(),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "id": "w", "name": "Write",
                     "input": {"file_path": "/elsewhere/themes/forest.json"}}]}})
                .to_string(),
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "w", "content": "ok"}]}})
                .to_string(),
                json!({"type": "result", "subtype": "success",
                       "result": format!("{text}: {answer}")})
                .to_string(),
            ]
        })
    }

    fn ask(view: &Entity<Workspace>, text: &str, found: bool, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.ask(text, found, window, cx)));
        heard(view, cx, |t| t.answer.is_some());
    }

    /// Waits until the fake agent, which answers on a thread of its own, has said what `done`
    /// asks of every question that went to it. Bounded: it gives up with a panic.
    fn heard(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        done: impl Fn(&manifold_core::customise_run::Turn) -> bool,
    ) {
        for _ in 0..400 {
            cx.run_until_parked();
            let all = cx.update(|_, cx| {
                view.read(cx).customise.talk.turns.iter().filter(|t| t.sent).all(&done)
            });
            if all {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the fake agent was not heard within 2 s");
    }

    fn windows(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| cx.windows().len())
    }

    /// #995: "Customise…" opens the drawer, empty, its field taking the keys; no window, pane or
    /// tab comes, and the folder has its guide and the tools' config.
    #[gpui::test]
    fn customise_opens_an_empty_drawer_and_no_window(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let before = cx.update(|_, cx| (view.read(cx).tabs.count(), view.read(cx).panes.len()));
        let windows_before = windows(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_customise(&super::OpenCustomise, window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.open, "no drawer");
            assert!(ws.customise.talk.turns.is_empty(), "it is not empty");
            assert!(ws.customise.run.is_none(), "an agent started before a question");
            let field = ws.customise.field.as_ref().unwrap();
            assert!(field.focus_handle(cx).is_focused(window));
            assert_eq!((ws.tabs.count(), ws.panes.len()), before);
        });
        assert_eq!(windows(cx), windows_before, "a window opened");
    }

    /// #995: a question shows in the drawer with each step and the answer; no trust or start
    /// question comes (no pane, no card), and the agent runs without a terminal.
    #[gpui::test]
    fn a_question_shows_its_steps_and_answer_in_the_drawer(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("The tabs are green.")), cx);
        let windows_before = windows(cx);
        ask(&view, "make the tabs green", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.open);
            let turn = &ws.customise.talk.turns[0];
            assert_eq!(turn.question, "make the tabs green");
            assert_eq!(turn.steps.len(), 1);
            assert_eq!(turn.steps[0].text, "Writing forest.json");
            assert_eq!(turn.steps[0].state, StepState::Done);
            assert_eq!(turn.answer.as_deref(), Some("make the tabs green: The tabs are green."));
            assert!(ws.asks.is_empty(), "a card came");
            assert!(!ws.panes.contains_key(&PANE));
        });
        assert_eq!(windows(cx), windows_before, "a window opened");
        let drawer = cx.debug_bounds("customise-drawer").expect("the drawer is not drawn");
        // #1172: WHEN Customise changes something the open drawer would cover THEN
        // the user can see the change without closing the drawer: the panes lie beside it.
        let panes: Vec<_> = cx.update(|_, cx| {
            view.read(cx).drags.pane_bounds.values().map(|s| s.bounds.get()).collect()
        });
        assert!(!panes.is_empty() && panes.iter().all(|p| p.right() <= drawer.left()), "{panes:?}");
        // Its folder: the guide, and Manifold's tools with no token written into the file.
        assert!(tmp.path().join(FOLDER).join(GUIDE).is_file());
        let mcp = std::fs::read_to_string(tmp.path().join(FOLDER).join(MCP_FILE)).unwrap();
        assert!(mcp.contains("${MANIFOLD_TOOLS_TOKEN}"), "a token in the file: {mcp}");
    }

    /// #1172: WHEN an answer has markdown emphasis or a list THEN the drawer shows it
    /// formatted, without asterisks.
    #[gpui::test]
    fn the_answer_shows_its_markdown_formatted(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = "**Press Turn on** below.\n\n- one\n- two";
        let (view, cx) = with_data(tmp.path(), Some(agent(said)), cx);
        cx.update(|window, _| window.record_painted_text(true));
        ask(&view, "make the tabs green", true, cx);
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let texts: Vec<String> = cx
            .update(|window, _| window.painted_text().iter().map(|p| p.text.to_string()).collect());
        assert!(texts.iter().any(|t| t.contains("Press Turn on")), "not drawn: {texts:?}");
        assert!(texts.iter().all(|t| !t.contains("**") && !t.starts_with("- ")), "{texts:?}");
    }

    /// #1171: WHEN a mod that waits for the drawer's yes reaches the network, runs
    /// programs or reads/writes outside its folder THEN the drawer's line says so before Turn on.
    #[test]
    fn the_drawer_says_what_a_waiting_mod_reaches() {
        let all = manifold_mods::trust::Reach::ALL.lines();
        assert_eq!(reach_said(&all).as_deref(), Some("Reaches network, programs, files"));
        let files = manifold_mods::trust::Reach { files: true, ..Default::default() }.lines();
        assert_eq!(reach_said(&files).as_deref(), Some("Reaches files"));
        assert_eq!(reach_said(&[]), None);
    }

    /// #995: a follow-up goes to the same agent, so it keeps what was said before.
    #[gpui::test]
    fn a_follow_up_goes_to_the_same_agent(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let into = heard.clone();
        let inner = agent("Done.");
        let fake: Fake = std::sync::Arc::new(move |line: &str| {
            into.lock().unwrap().push(line.to_owned());
            inner(line)
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        ask(&view, "make the tabs green", true, cx);
        let first = cx.update(|_, cx| view.read(cx).customise.runs);
        ask(&view, "and the title bar blue", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.customise.runs, first, "a second agent started");
            assert_eq!(ws.customise.talk.turns.len(), 2);
            assert!(ws.customise.talk.turns[1].answer.as_deref().unwrap().contains("title bar"));
        });
        assert_eq!(heard.lock().unwrap().len(), 2, "both went to one agent");
    }

    /// #995: closed, the drawer leaves the agent's last sentence under the title bar; a click
    /// there opens it again, and Esc closes it.
    #[gpui::test]
    fn closed_the_answer_shows_under_the_title_bar(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Made it. The tabs are green.")), cx);
        ask(&view, "make the tabs green", true, cx);
        assert!(cx.debug_bounds("answer-line").is_none(), "the line shows over the open drawer");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(!view.read(cx).customise.open, "Esc left it open"));
        let line = cx.debug_bounds("answer-line").expect("no line under the title bar");
        let said = cx.update(|_, cx| view.read(cx).customise.talk.line());
        assert_eq!(said.as_deref(), Some("The tabs are green."));
        cx.simulate_click(line.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).customise.open, "the click opened nothing"));
    }

    /// The Customise agent calls `request` as Manifold's tools would; its answer.
    fn call(
        view: &Entity<Workspace>,
        request: impl FnOnce(crate::agent_tools::Reply) -> ToolRequest,
        cx: &mut VisualTestContext,
    ) -> Outcome {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let request = request(tx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.agent_asks(request, window, cx)));
        cx.run_until_parked();
        rx.try_recv().expect("no answer")
    }

    /// #995: the agent's theme and layout switch at once, without a card, each with Undo, which
    /// brings back what was in use.
    #[gpui::test]
    fn a_switch_applies_at_once_with_undo(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        ask(&view, "a forest look", true, cx);
        let themes = tmp.path().join(crate::theme_files::FOLDER);
        std::fs::write(themes.join("forest.json"), r#"{"name": "Forest", "base": "nord"}"#)
            .unwrap();
        cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(themes))));
        let said = call(
            &view,
            |reply| ToolRequest::SetTheme { pane: PANE, theme: "forest".into(), reply },
            cx,
        );
        assert!(!said.is_error, "{said:?}");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.asks.is_empty(), "a card came");
            assert_eq!(crate::theme_files::in_use(cx).as_deref(), Some("forest"));
            let step = ws.customise.talk.turns[0].steps.last().unwrap();
            assert_eq!(step.text, "Theme: Forest");
            assert!(step.undo.is_some(), "no Undo");
        });
        let at = cx.update(|_, cx| view.read(cx).customise.talk.turns[0].steps.len() - 1);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise_undo(0, at, window, cx)));
        cx.update(|_, cx| {
            assert_eq!(crate::theme_files::in_use(cx), None, "Undo left the theme");
            let step = &view.read(cx).customise.talk.turns[0].steps[at];
            assert!(step.undo.is_none() && step.text.ends_with("undone"));
        });
        // #1173: WHEN the user undoes a change in the drawer THEN the agent's next
        // answer knows it is undone: the next question tells it.
        let next = cx.update(|_, cx| view.update(cx, |ws, _| ws.customise.talk.ask("and now?")));
        let next = next.expect("nothing works, so it goes");
        assert!(next.contains("The user undid \"Theme: Forest\""), "{next}");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.customise.talk.turns.pop()));
        let said = call(
            &view,
            |reply| ToolRequest::SetLayout {
                pane: PANE,
                layout: String::new(),
                workspace: false,
                reply,
            },
            cx,
        );
        assert!(!said.is_error, "{said:?}");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.asks.is_empty(), "a card came");
            let step = ws.customise.talk.turns[0].steps.last().unwrap();
            assert_eq!(step.text, "Layout: Default");
            assert!(step.undo.is_some(), "no Undo");
        });
        // #1173: WHEN the user goes back with Ctrl+Shift+R THEN the drawer offers no
        // Undo that would set the old layout or theme again.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        cx.update(|_, cx| {
            let mut steps = view.read(cx).customise.talk.turns.iter().flat_map(|t| &t.steps);
            assert!(steps.all(|s| s.undo.is_none()), "an Undo is left");
        });
    }

    /// #1170 (acceptance: Customise can check a mod it wrote the way the guide says, and a view
    /// that throws is told before it answers): `check_mod` is answered in the drawer, for its own
    /// mod that waits for Turn on too, without a card and without running it.
    #[gpui::test]
    fn the_drawer_answers_check_mod(cx: &mut TestAppContext) {
        assert!(customise_run::ALLOWED.contains(&"mcp__manifold__check_mod"));
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let (out, _said) = std::sync::mpsc::channel();
        cx.update(|_, cx| {
            cx.set_global(crate::mods::open(Some(tmp.path()), out));
            let from = json!({"clock": "customise"});
            crate::config::set_setting(cx, crate::mods::FROM_SETTING, from);
        });
        let at = tmp.path().join(crate::mods::FOLDER).join("clock");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("mod.json"), r#"{ "name": "Clock" }"#).unwrap();
        std::fs::write(at.join("main.js"), "manifold.show('tick');").unwrap();
        let check = |cx: &mut VisualTestContext| {
            call(&view, |reply| ToolRequest::CheckMod { pane: PANE, id: "clock".into(), reply }, cx)
        };
        let said = check(cx);
        assert!(!said.is_error && said.text.starts_with("OK: clock"), "{said:?}");
        assert!(said.text.contains(crate::mods::DRAWER_WAITS), "{said:?}");
        cx.update(|_, cx| assert!(view.read(cx).asks.is_empty(), "a card came"));
        std::fs::write(at.join("main.js"), "manifold.show(nope);").unwrap();
        let said = check(cx);
        assert!(said.is_error && said.text.contains("main.js:1"), "{said:?}");
    }

    /// Acceptance (#1170): WHEN the mod's view does not fit its place THEN the agent learns it
    /// before it answers: the size its view needs, and each float that is smaller.
    #[gpui::test]
    fn a_check_says_when_the_view_does_not_fit_its_float(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let layouts = tmp.path().join(crate::layout_files::FOLDER);
        std::fs::create_dir_all(&layouts).unwrap();
        for (name, width) in [("small", 88), ("wide", 400)] {
            let text = json!({"body": {"block": "panes", "float":
                [{"block": "mod:clock", "width": width, "height": 60}]}});
            std::fs::write(layouts.join(format!("{name}.json")), text.to_string()).unwrap();
        }
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let (out, _said) = std::sync::mpsc::channel();
        cx.update(|_, cx| {
            cx.set_global(crate::layout_files::open(Some(layouts.clone())));
            cx.set_global(crate::mods::open(Some(tmp.path()), out));
        });
        let at = tmp.path().join(crate::mods::FOLDER).join("clock");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("mod.json"), r#"{ "name": "Clock" }"#).unwrap();
        std::fs::write(at.join("main.js"), "manifold.show('02:06:30 in the night');").unwrap();
        let said = call(
            &view,
            |reply| ToolRequest::CheckMod { pane: PANE, id: "clock".into(), reply },
            cx,
        );
        assert!(!said.is_error && said.text.contains("\nIts view takes "), "{said:?}");
        assert!(said.text.contains("Does not fit: the float in layout \"small\""), "{said:?}");
        assert!(!said.text.contains("\"wide\""), "{said:?}");
        assert!(!said.text.contains("Cut:"), "{said:?}");
        // A text in a box of its own width: no larger float helps, so the box is named.
        let boxed = "manifold.show({ row: [{ text: '02:06:30 in the night', width: 50 }, \
            { text: 'a', width: 90 }] });";
        std::fs::write(at.join("main.js"), boxed).unwrap();
        let said = call(
            &view,
            |reply| ToolRequest::CheckMod { pane: PANE, id: "clock".into(), reply },
            cx,
        );
        assert_eq!(said.text.matches("\nCut: a text of width 50 holds").count(), 1, "{said:?}");
        assert_eq!(said.text.matches("\nCut:").count(), 1, "{said:?}");
    }

    /// #995: the agent gets only its few tools: anything else, a shell's way out included, is
    /// refused without a card; it never runs Bash or the web (`customise_run::args`).
    #[gpui::test]
    fn other_tools_are_refused_without_a_card(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let said = call(
            &view,
            |reply| ToolRequest::RunInPane {
                pane: PANE,
                command: "rm -rf ~".into(),
                cwd: tmp.path().to_path_buf(),
                reply,
            },
            cx,
        );
        assert_eq!(said, Outcome::error(NOT_HERE));
        cx.update(|_, cx| assert!(view.read(cx).asks.is_empty(), "a card came"));
        let workspace = call(
            &view,
            |reply| ToolRequest::SetLayout {
                pane: PANE,
                layout: String::new(),
                workspace: true,
                reply,
            },
            cx,
        );
        assert!(workspace.is_error);
    }

    /// #995: without Claude Code the drawer says so in one line, and nothing runs.
    #[gpui::test]
    fn without_claude_code_the_drawer_says_so_and_nothing_runs(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), None, cx);
        ask(&view, "make the tabs green", false, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.open && ws.customise.missing, "no drawer saying so");
            assert!(ws.customise.talk.turns.is_empty() && ws.customise.run.is_none());
        });
        cx.debug_bounds("customise-drawer").expect("the drawer is not drawn");
    }

    /// #1149: WHEN the settings file did not read at the start and the user asks Customise THEN
    /// it starts no run and one line says why; WHEN a later start reads the settings again THEN
    /// no mod runs that Customise wrote (it wrote none) and a question starts the agent again.
    #[gpui::test]
    fn no_agent_starts_while_the_settings_do_not_read(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        // A folder in the config file's place: it is there, and does not read.
        let file = tmp.path().join(manifold_config::paths::CONFIG_FILE);
        std::fs::create_dir(&file).unwrap();
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let answer = agent("Done.");
        let fake: Fake = std::sync::Arc::new(move |line: &str| {
            count.fetch_add(1, Ordering::SeqCst);
            answer(line)
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        assert!(cx.update(|_, cx| crate::mods::settings_unread(cx)), "the settings read");
        ask(&view, "write me a clock mod", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.run.is_none(), "an agent started");
            assert!(!ws.customise.marking, "it marks for a run that is not there");
            let turn = &ws.customise.talk.turns[0];
            assert!(turn.failed, "the question reads as answered");
            assert_eq!(
                turn.answer.as_deref(),
                Some(&*format!("Not started: {}", super::SETTINGS_UNREAD))
            );
        });
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the agent heard the question");
        // The next start reads the settings: the same question starts the agent.
        std::fs::remove_dir(&file).unwrap();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(tmp.path()))));
        assert!(!cx.update(|_, cx| crate::mods::settings_unread(cx)), "the settings do not read");
        ask(&view, "write me a clock mod", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(
                ws.customise.talk.turns[1].answer.as_deref().is_some_and(|a| a.ends_with("Done."))
            );
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    /// #1158: WHEN saving the mark of what Customise wrote fails THEN its agent ends,
    /// no question starts another in that run, and one line says why.
    #[gpui::test]
    fn an_agent_whose_mark_does_not_save_ends(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(crate::mods::FOLDER).join(CLOCK.0);
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        // It writes a mod and works on: its step stays open.
        let fake: Fake = std::sync::Arc::new(move |_: &str| {
            count.fetch_add(1, Ordering::SeqCst);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mod.json"), CLOCK.1).unwrap();
            std::fs::write(dir.join("main.js"), CLOCK.2).unwrap();
            let step = json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "w", "name": "Write",
                 "input": {"file_path": "/elsewhere/mods/clock/main.js"}}]}});
            vec![step.to_string()]
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[]));
        // The settings read; from now on they do not save: a folder in the file's place.
        let file = tmp.path().join(manifold_config::paths::CONFIG_FILE);
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir(&file).unwrap();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.ask("write me a clock mod", true, window, cx))
        });
        heard(&view, cx, |t| !t.steps.is_empty());
        cx.update(|_, cx| crate::mods::test_look(cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.run.is_none(), "the agent works on");
            let turn = &ws.customise.talk.turns[0];
            assert!(turn.failed, "the question reads as answered");
            let why = format!("Stopped: {}", crate::mods::NOT_MARKED);
            assert_eq!(turn.answer.as_deref(), Some(&*why));
            assert_eq!(crate::mods::test_rights(cx, CLOCK.0), None, "it ran without its yes");
        });
        // No question starts another in this run, also once the settings save again.
        std::fs::remove_dir(&file).unwrap();
        ask(&view, "and a calendar", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.run.is_none(), "another agent started");
            let turn = &ws.customise.talk.turns[1];
            let why = format!("Not started: {}", crate::mods::NOT_MARKED);
            assert!(turn.failed && turn.answer.as_deref() == Some(&*why), "{:?}", turn.answer);
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1, "another agent heard a question");
    }

    /// #1158: WHEN Customise's record cannot be written THEN no agent hears the question, and one
    /// line says why: without the record, a crash would leave what it wrote to run as the user's.
    #[gpui::test]
    fn no_agent_starts_without_its_record(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let answer = agent("Done.");
        let fake: Fake = std::sync::Arc::new(move |line: &str| {
            count.fetch_add(1, Ordering::SeqCst);
            answer(line)
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[]));
        // After the start, so no record is left over: a folder in its place.
        std::fs::create_dir(tmp.path().join(crate::mods::RECORD)).unwrap();
        ask(&view, "write me a clock mod", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.run.is_none(), "an agent started");
            assert!(!ws.customise.marking, "it marks for a run that is not there");
            let turn = &ws.customise.talk.turns[0];
            assert!(turn.failed, "the question reads as answered");
            let why = "Not started: the data folder cannot be written";
            assert_eq!(turn.answer.as_deref(), Some(why));
        });
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the agent heard the question");
    }

    /// #1158: a run that keeps no mods (it does not own the data folder) marks nothing its agent
    /// writes there, so its agent gets no mods folder and its guide names none.
    #[gpui::test]
    fn a_run_without_the_mods_gives_customise_no_mods_folder(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let guide = tmp.path().join(FOLDER).join(GUIDE);
        let mods = tmp.path().join(crate::mods::FOLDER);
        let gallery = manifold_core::flags::Flags::this_build().gallery;
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        ask(&view, "make the tabs green", true, cx);
        let told = std::fs::read_to_string(&guide).unwrap();
        let without = manifold_core::customise::guide(false, gallery);
        assert_eq!(told, without, "its guide names the mods");
        assert!(!mods.exists(), "it has a mods folder");
        // The run that keeps the mods: its next agent gets them.
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[]));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.customise_over(cx)));
        ask(&view, "write me a clock mod", true, cx);
        let told = std::fs::read_to_string(&guide).unwrap();
        let flag = manifold_core::flags::Flags::this_build().mods;
        assert_eq!(told, manifold_core::customise::guide(flag, gallery));
    }

    /// #995: closed while Claude works, it goes on; the line under the title bar shows the step
    /// it is on, and a follow-up asked meanwhile waits for the first answer, then goes.
    #[gpui::test]
    fn closed_while_it_works_it_goes_on(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let into = sent.clone();
        // It answers nothing at first: a step that stays open, as a long write.
        let fake: Fake = std::sync::Arc::new(move |line: &str| {
            into.lock().unwrap().push(line.to_owned());
            vec![
                json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "id": "w", "name": "Write",
                     "input": {"file_path": "/elsewhere/themes/forest.json"}}]}})
                .to_string(),
            ]
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        let step = |t: &manifold_core::customise_run::Turn| !t.steps.is_empty();
        for question in ["make the tabs green", "and the title bar blue"] {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.ask(question, true, window, cx)));
            heard(&view, cx, step);
        }
        assert_eq!(sent.lock().unwrap().len(), 1, "the follow-up went while the first works");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.debug_bounds("answer-line").expect("no line under the title bar");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.customise.open && ws.customise.run.is_some(), "it stopped");
            assert_eq!(ws.customise.talk.line().as_deref(), Some("Writing forest.json\u{2026}"));
        });
        let done = json!({"type": "result", "subtype": "success", "result": "Green."}).to_string();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let runs = ws.customise.runs;
                ws.customise_heard(runs, vec![super::Io::Line(done)], cx)
            })
        });
        heard(&view, cx, step);
        assert_eq!(sent.lock().unwrap().len(), 2, "the follow-up did not go after the answer");
        assert!(sent.lock().unwrap()[1].contains("title bar blue"));
    }

    /// #1020: the mods' looks mark what they read only while
    /// the agent answers, not while it waits for the next question.
    #[gpui::test]
    fn mods_are_marked_only_while_it_answers(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let marking =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).customise.marking);
        ask(&view, "make the tabs green", true, cx);
        assert!(!marking(cx), "it marks after its answer");
        // One that has not answered yet marks, until Start over ends it.
        let quiet: Fake = std::sync::Arc::new(|_: &str| Vec::new());
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.customise_over(cx)));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.customise.fake = Some(quiet)));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.ask("and blue", true, window, cx)));
        assert!(marking(cx), "it does not mark while it answers");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.customise_over(cx)));
        assert!(!marking(cx), "it marks after Start over");
    }

    const CLOCK: (&str, &str, &str) = ("clock", r#"{ "name": "Clock" }"#, "manifold.show('tick');");

    /// #1020: a step the agent takes after its turn ended (a CLI that ended it early) still
    /// marks what it wrote.
    #[gpui::test]
    fn a_step_after_the_answer_still_marks(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[]));
        ask(&view, "make the tabs green", true, cx);
        cx.update(|_, cx| crate::mods::test_grace_over(cx));
        let dir = tmp.path().join(crate::mods::FOLDER).join(CLOCK.0);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mod.json"), CLOCK.1).unwrap();
        std::fs::write(dir.join("main.js"), CLOCK.2).unwrap();
        let step = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "late", "name": "Write",
             "input": {"file_path": "/elsewhere/mods/clock/main.js"}}]}})
        .to_string();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let runs = ws.customise.runs;
                ws.customise_heard(runs, vec![super::Io::Line(step)], cx)
            })
        });
        cx.update(|_, cx| crate::mods::test_look(cx));
        let waiting = cx.update(|_, cx| crate::mods::waiting_in_drawer(cx));
        assert_eq!(waiting.len(), 1, "the late write runs without its yes");
    }

    /// #1026: WHEN Build from recipe's agent writes a mod THEN it waits
    /// for the user's Turn on in the drawer.
    #[gpui::test]
    fn a_mod_a_recipe_build_writes_waits_for_turn_on(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(crate::mods::FOLDER).join(CLOCK.0);
        let answer = agent("Done.");
        let writes: Fake = std::sync::Arc::new(move |line: &str| {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mod.json"), CLOCK.1).unwrap();
            std::fs::write(dir.join("main.js"), CLOCK.2).unwrap();
            answer(line)
        });
        let (view, cx) = with_data(tmp.path(), Some(writes), cx);
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[]));
        ask(&view, &manifold_core::gallery::recipe_ask("Christmas", "christmas"), true, cx);
        cx.update(|_, cx| crate::mods::test_look(cx));
        cx.update(|_, cx| {
            let waiting = crate::mods::waiting_in_drawer(cx);
            assert_eq!(waiting.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), [CLOCK.0]);
            assert_eq!(crate::mods::test_rights(cx, CLOCK.0), None, "it ran without its yes");
            // #1171: WHEN it reaches none of the network, programs and files THEN the
            // line stays as short as today.
            let hash = &waiting[0].2;
            assert_eq!(super::reach_said(&crate::mods::reach_of(cx, CLOCK.0, hash)), None);
            // #1169, Acceptance: its place says it waits for Turn on.
            let said = super::super::mods::placeholder(CLOCK.0, cx);
            assert_eq!(said, crate::mods::WAITS_FOR_TURN_ON);
        });
    }

    /// #1020: Turn on in the drawer counts only once its row has shown for `ASK_GUARD`.
    #[gpui::test]
    fn the_drawers_turn_on_waits_for_its_guard(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let _said =
            cx.update(|_, cx| crate::mods::test_mods_from(cx, tmp.path(), &[CLOCK], "customise"));
        set_motion(manifold_ui::motion::Mode::Off, cx);
        ask(&view, "make the tabs green", true, cx);
        draw(cx);
        cx.update(|window, _| window.activate_window());
        draw(cx);
        press_row("drawer-mod-clock-Turn on", cx);
        assert_eq!(waiting(cx), ["clock"], "a Turn on at once counted");
        std::thread::sleep(ASK_GUARD);
        press_row("drawer-mod-clock-Turn on", cx);
        assert!(waiting(cx).is_empty(), "the Turn on after its guard did not count");
    }

    /// #1162: WHEN Customise changed a mod that was there before and the user presses
    /// No on its row in the drawer THEN the mod as it was before is back at once and runs without
    /// a question, and the row does not come again.
    #[gpui::test]
    fn the_drawers_no_puts_a_changed_mod_back(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        let _said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &[CLOCK]));
        let runs = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::mods::test_rights(cx, CLOCK.0)).is_some()
        };
        assert!(runs(cx));
        let main = tmp.path().join(crate::mods::FOLDER).join(CLOCK.0).join("main.js");
        cx.update(|_, cx| crate::mods::customise_started(cx));
        std::fs::write(&main, "manifold.show('tock tock');").unwrap();
        cx.update(|_, cx| crate::mods::test_look(cx));
        assert_eq!(waiting(cx), ["clock"]);
        assert!(!runs(cx), "Customise's version runs without its yes");
        // #1169: it was there before, so the drawer says it changed, and its place that it waits.
        cx.update(|_, cx| {
            assert_eq!(super::waiting_line(CLOCK.0, "Clock", cx), "Changed mod: Clock");
            assert!(crate::mods::waits_in_drawer(cx, CLOCK.0));
        });
        set_motion(manifold_ui::motion::Mode::Off, cx);
        cx.update(|window, _| window.activate_window());
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        draw(cx);
        std::thread::sleep(ASK_GUARD);
        press_row("drawer-mod-clock-No", cx);
        assert!(waiting(cx).is_empty(), "its row came again");
        assert_eq!(std::fs::read_to_string(&main).unwrap(), CLOCK.2);
        assert!(runs(cx), "the mod as it was does not run");
    }

    /// A press on a waiting mod's button, right away.
    fn press_row(selector: &'static str, cx: &mut VisualTestContext) {
        let button = cx.debug_bounds(selector).expect("its row is not drawn");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
    }

    /// The mods that wait in the drawer, by id.
    fn waiting(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| crate::mods::waiting_in_drawer(cx)).into_iter().map(|w| w.0).collect()
    }

    /// The open drawer of a window in front, without motion, with mods `a` and `b` waiting in it
    /// and their guard over.
    fn two_waiting<'a>(
        dir: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (view, cx) = with_data(dir, Some(agent("Done.")), cx);
        let mods = [("a", CLOCK.1, CLOCK.2), ("b", CLOCK.1, CLOCK.2)];
        let said = cx.update(|_, cx| crate::mods::test_mods_from(cx, dir, &mods, "customise"));
        // What the mods say is not asked for here; the receiver stays until the test ends.
        std::mem::forget(said);
        set_motion(manifold_ui::motion::Mode::Off, cx);
        cx.update(|window, _| window.activate_window());
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        draw(cx);
        std::thread::sleep(ASK_GUARD);
        (view, cx)
    }

    /// #1169: WHEN the agent is still working THEN the drawer offers no Turn on yet
    /// for what it wrote; a mod it made says New, and its place says it waits for Turn on.
    #[gpui::test]
    fn no_turn_on_while_the_agent_works(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = two_waiting(tmp.path(), cx);
        cx.update(|_, cx| {
            assert_eq!(super::waiting_line("a", "A", cx), "New mod: A");
            assert!(crate::mods::waits_in_drawer(cx, "a"));
            assert!(!crate::mods::waits_in_drawer(cx, "nope"));
        });
        assert!(cx.debug_bounds("drawer-mod-a-Turn on").is_some(), "no row once it answered");
        let working =
            customise_run::Turn { question: "a clock".into(), sent: true, ..Default::default() };
        cx.update(|_, cx| view.update(cx, |ws, _| ws.customise.talk.turns.push(working)));
        draw(cx);
        assert!(cx.debug_bounds("drawer-mod-a-Turn on").is_none(), "a Turn on while it works");
        let answered = |ws: &mut Workspace| {
            ws.customise.talk.turns.last_mut().unwrap().answer = Some("Done.".into());
        };
        cx.update(|_, cx| view.update(cx, |ws, _| answered(ws)));
        draw(cx);
        assert!(cx.debug_bounds("drawer-mod-a-Turn on").is_some(), "no Turn on after the answer");
    }

    /// #1020: a double click on one row's Turn on turns on that mod only: the row that slides
    /// under the pointer waits again.
    #[gpui::test]
    fn a_row_that_slid_under_the_pointer_waits_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx) = two_waiting(tmp.path(), cx);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a"], "b was not turned on");
        press_row("drawer-mod-a-Turn on", cx);
        assert_eq!(waiting(cx), ["a"], "the second click turned on the other mod");
        std::thread::sleep(ASK_GUARD);
        press_row("drawer-mod-a-Turn on", cx);
        assert!(waiting(cx).is_empty(), "a took no yes once it waited");
    }

    /// #1020: a row whose mod's code changed waits again, though nothing moved.
    #[gpui::test]
    fn a_row_with_new_code_waits_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx) = two_waiting(tmp.path(), cx);
        let main = tmp.path().join(crate::mods::FOLDER).join("b").join("main.js");
        std::fs::write(main, "manifold.show('other code');").unwrap();
        cx.update(|_, cx| crate::mods::test_look(cx));
        draw(cx);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a", "b"], "a press meant for the old code counted");
    }

    /// #1020: a click that only brings the window to the front, and one while it is not in
    /// front, turn on nothing.
    #[gpui::test]
    fn a_click_that_brings_the_window_to_the_front_turns_on_nothing(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx) = two_waiting(tmp.path(), cx);
        cx.deactivate_window();
        draw(cx);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a", "b"], "a press counted while the window was behind");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a", "b"], "the click that brought the window up counted");
        std::thread::sleep(ASK_GUARD);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a"]);
    }

    /// #1020: rows that moved (the window's size) or came up anew (the drawer opened) wait again.
    #[gpui::test]
    fn rows_that_moved_or_came_up_anew_wait_again(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = two_waiting(tmp.path(), cx);
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(500.0)));
        draw(cx);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a", "b"], "a press counted on rows that just moved");
        std::thread::sleep(ASK_GUARD);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_drawer(window, cx)));
        draw(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a", "b"], "a press counted on rows that just came up");
        std::thread::sleep(ASK_GUARD);
        press_row("drawer-mod-b-Turn on", cx);
        assert_eq!(waiting(cx), ["a"]);
    }

    /// #995: an agent that ends leaves its question answered with why; the next question starts
    /// a new one.
    #[gpui::test]
    fn an_agent_that_ends_says_why_and_the_next_question_starts_one(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        ask(&view, "make the tabs green", true, cx);
        let first = cx.update(|_, cx| view.read(cx).customise.runs);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.end_customise(cx)));
        ask(&view, "and blue", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.runs > first, "no new agent");
            assert!(ws.customise.talk.turns[1].answer.is_some());
        });
    }

    /// #1034: a sign-in error reads as one line that says how to sign in, and that agent goes:
    /// the next question, after the sign-in, starts one anew and gets its answer.
    #[gpui::test]
    fn a_sign_in_error_says_how_and_the_next_ask_starts_afresh(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let normal = agent("Done.");
        let fake: Fake = std::sync::Arc::new(move |line: &str| {
            if count.fetch_add(1, Ordering::SeqCst) > 0 {
                return normal(line);
            }
            let error = "OAuth token has expired. Please obtain a new token or refresh your \
                existing token.";
            vec![
                json!({"type": "system", "subtype": "init"}).to_string(),
                json!({"type": "result", "subtype": "success", "is_error": true,
                       "result": error})
                .to_string(),
            ]
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        ask(&view, "make the tabs green", true, cx);
        let first = cx.update(|_, cx| {
            let ws = view.read(cx);
            let turn = &ws.customise.talk.turns[0];
            assert_eq!(turn.answer.as_deref(), Some(customise_run::SIGNED_OUT));
            assert!(turn.failed);
            assert!(ws.customise.run.is_none(), "the signed-out agent still runs");
            ws.customise.runs
        });
        ask(&view, "make the tabs green", true, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.customise.runs > first, "the question went to the agent that failed");
            let turn = &ws.customise.talk.turns[1];
            assert_eq!(turn.answer.as_deref(), Some("make the tabs green: Done."));
            assert!(!turn.failed);
        });
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// #1034: a question that waited behind the one that met the sign-in error is never written
    /// to that agent; it gets the same line, and the next ask starts afresh.
    #[gpui::test]
    fn a_waiting_question_does_not_go_to_the_signed_out_agent(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let fake: Fake = std::sync::Arc::new(move |_: &str| {
            count.fetch_add(1, Ordering::SeqCst);
            vec![
                json!({"type": "result", "subtype": "success", "is_error": true,
                       "result": "Invalid API key \u{b7} Please run /login"})
                .to_string(),
            ]
        });
        let (view, cx) = with_data(tmp.path(), Some(fake), cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.ask("make the tabs green", true, window, cx);
                ws.ask("and the sidebar blue", true, window, cx);
            })
        });
        heard(&view, cx, |t| t.answer.is_some());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            for turn in &ws.customise.talk.turns {
                assert_eq!(turn.answer.as_deref(), Some(customise_run::SIGNED_OUT));
            }
            assert!(ws.customise.run.is_none());
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1, "the waiting question went to it");
    }

    /// The picker of `view`, opened as Ctrl+K opens it, Claude Code there or not as `found`
    /// says; its keys bound as the app binds them. What it hands the workspace goes into the
    /// list returned.
    fn ctrl_k(
        view: &Entity<Workspace>,
        found: bool,
        cx: &mut VisualTestContext,
    ) -> (Entity<crate::picker::Picker>, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        cx.update(|_, cx| cx.bind_keys(crate::picker::bindings(Some("ctrl-k"))));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_picker(&Default::default(), window, cx))
        });
        let picker = cx.update(|_, cx| view.read(cx).open.picker.as_ref().unwrap().0.clone());
        cx.update(|_, cx| picker.update(cx, |p, _| p.assume_claude(found)));
        let handed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let into = handed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, event: &crate::picker::PickerEvent, _| {
                let crate::picker::PickerEvent::Closed(run) = event;
                let ask = run.as_ref().and_then(|a| a.as_any().downcast_ref::<AskManifold>());
                into.borrow_mut().push(ask.map_or("closed".into(), |a| a.text.clone()));
            })
            .detach()
        });
        (picker, handed)
    }

    fn mode(picker: &Entity<crate::picker::Picker>, cx: &mut VisualTestContext) -> Mode {
        cx.update(|_, cx| picker.read(cx).mode())
    }

    /// #986: a hit keeps Ctrl+K a search; with none, an instruction turns it into the line that
    /// asks, and Enter hands it to the Customise drawer's agent.
    #[gpui::test]
    fn ctrl_k_asks_only_when_nothing_matches_an_instruction(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (picker, handed) = ctrl_k(&view, true, cx);
        // "Web" is a saved workspace: a hit, so it stays a search.
        cx.simulate_input("web");
        assert_eq!(mode(&picker, cx), Mode::Search);
        cx.simulate_keystrokes("backspace backspace backspace");
        cx.simulate_input("make the tabs green");
        assert_eq!(mode(&picker, cx), Mode::Ask);
        cx.simulate_keystrokes("enter");
        assert_eq!(*handed.borrow(), ["make the tabs green"]);
    }

    /// #986: Tab switches by hand both ways; Esc while it asks goes back to the search, then
    /// closes; Shift+Enter asks from the search too.
    #[gpui::test]
    fn tab_switches_esc_goes_back_and_shift_enter_asks(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (picker, handed) = ctrl_k(&view, true, cx);
        cx.simulate_input("web");
        cx.simulate_keystrokes("tab");
        assert_eq!(mode(&picker, cx), Mode::Ask, "by hand, over a hit");
        cx.simulate_keystrokes("tab");
        assert_eq!(mode(&picker, cx), Mode::Search);
        cx.simulate_keystrokes("tab escape");
        assert_eq!(mode(&picker, cx), Mode::Search, "Esc goes back first");
        assert!(handed.borrow().is_empty(), "it closed");
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(*handed.borrow(), ["web"]);
    }

    /// #986: without Claude Code the prompt line says so and Enter sends nothing.
    #[gpui::test]
    fn without_claude_code_the_prompt_line_sends_nothing(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (picker, handed) = ctrl_k(&view, false, cx);
        cx.simulate_input("make the tabs green");
        assert_eq!(mode(&picker, cx), Mode::Ask);
        cx.simulate_keystrokes("enter shift-enter");
        assert!(handed.borrow().is_empty(), "it sent {:?}", handed.borrow());
    }

    /// #1026: the agent may write where the guides put a shared entry.
    #[test]
    fn the_agent_writes_in_the_share_folder_too() {
        let data = std::path::Path::new("/data");
        let names = |mods, gallery| -> Vec<String> {
            let dirs = super::folders(data, mods, gallery);
            dirs.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(names(false, true), ["themes", "layouts", "share"]);
        assert_eq!(names(true, true), ["themes", "layouts", "share", "mods"]);
        // The gallery is off in a release: no folder for it, nor a guide that names one.
        assert_eq!(names(true, false), ["themes", "layouts", "mods"]);
    }

    /// #942: with the gallery off, Customise makes no `share` folder and keeps one that is there.
    #[test]
    fn the_share_folder_is_made_only_with_the_gallery_on() {
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join(manifold_core::gallery::SHARE_DIR);
        super::ensure_with(tmp.path(), false, false).unwrap();
        assert!(!share.exists());
        let told = std::fs::read_to_string(tmp.path().join(FOLDER).join(GUIDE)).unwrap();
        assert!(!told.contains("share"), "{told}");
        super::ensure_with(tmp.path(), false, true).unwrap();
        assert!(share.is_dir());
        super::ensure_with(tmp.path(), false, false).unwrap();
        assert!(share.is_dir(), "a folder that is there stays");
    }

    /// Draws the window and lets what it started run.
    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn set_motion(mode: manifold_ui::motion::Mode, cx: &mut VisualTestContext) {
        use manifold_ui::motion::{self, Motion};
        cx.update(|_, cx| motion::set(cx, Motion { mode, ..Motion::default() }));
    }

    /// #1035: the drawer slides out: closed, it is still drawn until its slide ends, then gone.
    #[gpui::test]
    fn the_drawer_slides_out(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        set_motion(manifold_ui::motion::Mode::On, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        assert!(cx.debug_bounds("customise-drawer").is_some(), "no drawer");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_drawer(window, cx)));
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).customise.closing), "it did not slide out");
        assert!(cx.debug_bounds("customise-drawer").is_some(), "it went at once");
        cx.executor().advance_clock(std::time::Duration::from_millis(super::SLIDE_MS * 4));
        draw(cx);
        assert!(!cx.update(|_, cx| view.read(cx).customise.closing), "it is still sliding");
        assert!(cx.debug_bounds("customise-drawer").is_none(), "it stayed");
    }

    /// #1035: a close's slide out is not ended by an earlier close's timer, after a reopen.
    #[gpui::test]
    fn an_old_slide_does_not_end_a_newer_one(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        set_motion(manifold_ui::motion::Mode::On, cx);
        let ms = cx.update(|_, cx| manifold_ui::motion::ms(cx, super::SLIDE_MS));
        let step = std::time::Duration::from_millis(ms * 2 / 3);
        let open = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
            draw(cx);
        };
        let close = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_drawer(window, cx)));
            draw(cx);
        };
        open(cx);
        close(cx);
        cx.executor().advance_clock(step / 2);
        open(cx);
        close(cx);
        // The first close's timer has run out; the second's has not.
        cx.executor().advance_clock(step);
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).customise.closing), "the old timer ended it");
        assert!(cx.debug_bounds("customise-drawer").is_some(), "it went before its slide ended");
    }

    /// #1035: with reduced motion the drawer goes at once.
    #[gpui::test]
    fn with_reduced_motion_the_drawer_goes_at_once(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        set_motion(manifold_ui::motion::Mode::Off, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_drawer(window, cx)));
        draw(cx);
        assert!(!cx.update(|_, cx| view.read(cx).customise.closing));
        assert!(cx.debug_bounds("customise-drawer").is_none(), "it slid out");
    }

    /// #1035: the title bar's button opens the drawer, and closes it while it is open.
    #[gpui::test]
    fn the_title_bar_button_opens_and_closes_the_drawer(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        set_motion(manifold_ui::motion::Mode::Off, cx);
        draw(cx);
        let open = |cx: &mut VisualTestContext| {
            let button = cx.debug_bounds("ask-btn").expect("no button in the title bar");
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            draw(cx);
            cx.update(|_, cx| view.read(cx).customise.open)
        };
        assert!(open(cx), "the first click opened no drawer");
        assert!(cx.debug_bounds("customise-drawer").is_some());
        assert!(!open(cx), "the second click left it open");
        assert!(cx.debug_bounds("customise-drawer").is_none());
    }

    /// #1035: an empty drawer offers asks; a click on one sends it to the agent.
    #[gpui::test]
    fn an_example_is_asked_on_a_click(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = with_data(tmp.path(), Some(agent("Done.")), cx);
        set_motion(manifold_ui::motion::Mode::Off, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.customise(true, window, cx)));
        draw(cx);
        let chip = cx.debug_bounds("drawer-example-0").expect("no example in the empty drawer");
        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        heard(&view, cx, |t| t.answer.is_some());
        draw(cx);
        cx.update(|_, cx| {
            let talk = &view.read(cx).customise.talk;
            assert_eq!(talk.turns.len(), 1);
            assert_eq!(talk.turns[0].question, super::EXAMPLES[0]);
            assert_eq!(talk.turns[0].answer.as_deref(), Some("Make the tabs green: Done."));
        });
        assert!(cx.debug_bounds("drawer-example-0").is_none(), "the examples stayed");
    }
}
