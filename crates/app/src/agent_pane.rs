//! An agent pane (#360, flag `ACP_PANE`): a coding agent over ACP (`manifold_acp`) instead of a
//! terminal. The agent draws nothing itself; this view draws its session: the conversation (the
//! user's prompts, the agent's answers as Markdown, its thoughts folded), each tool call with its
//! kind and status (its output and diff on a click), the plan, the permission the agent waits
//! for, and the composer at the bottom (Enter sends, Shift+Enter is a new line, Esc stops the
//! turn).
//!
//! Until an agent is picked the pane lists the known ones, those installed on `PATH` first and the
//! others folded under one row; a debug build adds the scripted demo agent, which needs no install. The agent's process belongs
//! to the view: it ends with the pane.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, ScrollHandle, ScrollWheelEvent, SharedString, StyledText, Task,
    TextRun, Window, div, prelude::*, px, relative,
};
use manifold_acp::agents::{self, AGENTS, AgentDef, DEMO_ID, Launch};
use manifold_acp::process::{self, Io, Running};
use manifold_acp::session::{Ask, AuthMethod, OptionKind};
use manifold_acp::transcript::{
    Entry, PlanEntry, PlanStatus, ToolCall, ToolContent, ToolKind, ToolStatus,
};
use manifold_acp::{Phase, Session, Status};
use manifold_core::agent_pane::{agent_of, leaf_state};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::markdown::{self, Block, Link, Rich};
use manifold_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, ScrollArea, Size, TextFieldEvent, TextInput, Tip,
    chrome, cut_text, hsla, mono_font, ui_font,
};
use serde_json::Value;

use crate::icons::{self, icon};

/// Lines of a tool's output or diff shown before "… more lines".
const MAX_TOOL_LINES: usize = 40;
/// A press on an ask this soon after it was first drawn is not for it: a double click or a held
/// Enter meant for the one before.
pub(crate) const ASK_GUARD: Duration = Duration::from_millis(500);

/// The agent's answers read as Markdown, by entry number, with the length of the text read: an
/// answer only grows.
type Parsed = HashMap<usize, (usize, Vec<Block>)>;

/// What a pane tells the workspace.
pub enum AgentPaneEvent {
    /// Its leaf's `acp` changed (an agent was picked): store it.
    Save(Value),
    /// A click or a key in it: this is the active pane now.
    Activate,
    /// Its status changed: the header and the sidebar draw it.
    Status,
    /// Its agent started as this process: the tools answer it and what it starts (#503).
    Started(u32),
}

/// How an agent starts.
#[derive(Clone)]
enum Start {
    Program(Launch),
    /// The scripted demo, on threads of this process.
    Demo,
}

/// An agent the pane can start.
#[derive(Clone)]
struct Choice {
    id: &'static str,
    label: &'static str,
    /// `None`: not installed; the tooltip says how.
    launch: Option<Start>,
    install: &'static str,
}

/// The agents offered, installed ones first, the demo last (debug builds only).
fn choices() -> Vec<Choice> {
    let mut list: Vec<Choice> = AGENTS
        .iter()
        .map(|a: &AgentDef| Choice {
            id: a.id,
            label: a.label,
            launch: a.locate_here().map(Start::Program),
            install: a.install,
        })
        .collect();
    list.sort_by_key(|c| c.launch.is_none());
    if let Some(demo) = demo_choice() {
        list.push(demo);
    }
    list
}

fn demo_choice() -> Option<Choice> {
    cfg!(debug_assertions).then_some(Choice {
        id: DEMO_ID,
        label: "Demo agent",
        launch: Some(Start::Demo),
        install: "",
    })
}

/// The demo's pause between steps: none in a test.
const DEMO_STEP: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 0 } else { 350 });

fn label_of(id: &str) -> &'static str {
    if id == DEMO_ID {
        return "Demo agent";
    }
    agents::find(id).map_or("Agent", |a| a.label)
}

/// The agent's process and the session on it.
struct Run {
    session: Session,
    process: Option<Running>,
    _reader: Task<()>,
}

pub struct AgentPane {
    agent: Option<&'static str>,
    /// The agents offered, looked up on `PATH` when the list is shown, not at every frame.
    choices: Vec<Choice>,
    /// The agents not installed are listed under their fold.
    show_missing: bool,
    run: Option<Run>,
    /// Why the agent did not start.
    failed: Option<String>,
    cwd: PathBuf,
    composer: Entity<TextInput>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The view keeps to the newest entry while the user has not scrolled up.
    follow: bool,
    seen_revision: u64,
    /// The thoughts and tool calls opened, by their number from the session's start.
    open: HashSet<usize>,
    last_status: Option<Status>,
    /// The last Stop: a second one ends an agent ignoring the cancel, but not as a double click.
    stopped: Option<Instant>,
    /// The ask drawn in front (its number) and when it was first, for [`ASK_GUARD`].
    front_ask: Option<(u64, Instant)>,
    /// The servers offered to the agent (ACP `McpServer`): Manifold's tools (#408) and the MCP
    /// library's (#629); empty: it gets none.
    tools: Vec<Value>,
    /// What the agent's process gets on top of the app's environment.
    env: Vec<(String, Option<String>)>,
    /// Read once per change, not per frame.
    parsed: Parsed,
    /// The `PATH` lookup under way ([`Self::look_up`]); a new one replaces it.
    lookup: Task<()>,
}

impl EventEmitter<AgentPaneEvent> for AgentPane {}

impl AgentPane {
    /// The pane of a leaf whose `acp` is `raw` (untrusted: from disk or another device), in folder
    /// `cwd`, offering its agents `tools`, their processes with `env`. An agent it names starts at
    /// once.
    pub fn new(
        raw: &Value,
        cwd: PathBuf,
        tools: Vec<Value>,
        env: Vec<(String, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            let mut input = TextInput::new(true, "", cx);
            input.set_placeholder("Message the agent".into(), cx);
            input.set_submit_on_enter(true);
            input
        });
        cx.subscribe(&composer, |this: &mut Self, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit => this.send(cx),
            TextFieldEvent::Changed => cx.notify(),
        })
        .detach();
        let mut pane = AgentPane {
            agent: None,
            choices: Vec::new(),
            show_missing: false,
            run: None,
            failed: None,
            cwd,
            composer,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            follow: true,
            seen_revision: 0,
            open: HashSet::new(),
            last_status: None,
            stopped: None,
            front_ask: None,
            tools,
            env,
            parsed: HashMap::new(),
            lookup: Task::ready(()),
        };
        pane.look_up(agent_of(raw).map(str::to_owned), window, cx);
        pane
    }

    /// Looks the agents up on `PATH` off the UI thread (an entry on a dead share would block it),
    /// then starts the one named `then`. When the pane itself holds the keys (the active pane at a
    /// restore, or a Restart), they go on to the composer.
    fn look_up(&mut self, then: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let found = cx.background_executor().spawn(async { choices() });
        self.lookup = cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |pane, cx| {
                    pane.offer(found);
                    if let Some(name) = then {
                        let id = pane.choices.iter().find(|c| c.id == name).map(|c| c.id);
                        match id {
                            Some(id) => {
                                pane.start(id, window, cx);
                                if pane.focus.is_focused(window) {
                                    pane.take_focus(window, cx);
                                }
                            }
                            None => {
                                pane.failed = Some(format!("Unknown agent: {name}"));
                                pane.status_changed(cx);
                            }
                        }
                    }
                    cx.notify();
                })
            });
        });
    }

    /// The agents to pick from; with none installed, the others are listed unfolded.
    fn offer(&mut self, choices: Vec<Choice>) {
        self.show_missing = !choices.iter().any(|c| c.launch.is_some());
        self.choices = choices;
    }

    /// What takes the keys: the composer once an agent runs, else the pane.
    pub fn focus_target(&self, cx: &App) -> FocusHandle {
        if self.agent.is_some() {
            self.composer.read(cx).focus_handle(cx)
        } else {
            self.focus.clone()
        }
    }

    /// The agent it runs, by its id in `manifold_acp::agents`; `None` before one is chosen.
    pub fn agent_id(&self) -> Option<&'static str> {
        self.agent
    }

    /// Which agent it is, without its session's title: what screenshot mode shows (#762).
    pub fn kind(&self) -> SharedString {
        self.agent.map_or("Agent pane", label_of).into()
    }

    /// The name in its header.
    pub fn title(&self) -> SharedString {
        let label = self.agent.map_or("Agent pane", label_of);
        let named = self.run.as_ref().and_then(|r| r.session.agent_title());
        match named {
            Some(name) if self.agent != Some(DEMO_ID) => name.to_owned().into(),
            _ => label.into(),
        }
    }

    /// Its status for the header; `None` before an agent is picked.
    pub fn status(&self) -> Option<Status> {
        if self.failed.is_some() {
            return Some(Status::Ended);
        }
        self.run.as_ref().map(|r| r.session.status())
    }

    #[cfg(test)]
    pub fn session(&self) -> Option<&Session> {
        self.run.as_ref().map(|r| &r.session)
    }

    #[cfg(test)]
    pub fn composer_text(&self, cx: &App) -> SharedString {
        self.composer.read(cx).text()
    }

    #[cfg(test)]
    pub fn env(&self) -> &[(String, Option<String>)] {
        &self.env
    }

    /// Starts agent `id` in the pane's folder.
    fn start(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.agent = Some(id);
        self.failed = None;
        self.run = None;
        self.open.clear();
        self.parsed.clear();
        self.follow = true;
        self.composer
            .update(cx, |c, cx| c.set_placeholder(format!("Message {}", label_of(id)).into(), cx));
        let launch = self.choices.iter().find(|c| c.id == id).and_then(|c| c.launch.clone());
        let Some(launch) = launch else {
            self.failed = Some(format!("{} is not installed", label_of(id)));
            self.status_changed(cx);
            return;
        };
        let started = match &launch {
            Start::Program(launch) => process::spawn(launch, &self.cwd, &self.env),
            Start::Demo => process::demo(DEMO_STEP),
        };
        let process = match started {
            Ok(p) => p,
            Err(e) => {
                self.failed = Some(format!("{} did not start: {e}", label_of(id)));
                self.status_changed(cx);
                return;
            }
        };
        if let Some(pid) = process.pid() {
            cx.emit(AgentPaneEvent::Started(pid));
        }
        let events = process.events.clone();
        let reader = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let batch = process::batch(first, &events);
                let ended = batch.iter().any(|io| matches!(io, Io::Exited(_)));
                let alive = this.update(cx, |pane, cx| pane.take(batch, cx));
                if alive.is_err() || ended {
                    return;
                }
                // A flood of lines comes back here at once: the event loop runs between batches.
                yield_now().await;
            }
        });
        let cwd = self.cwd.to_string_lossy().into_owned();
        let session =
            Session::start(&cwd, env!("CARGO_PKG_VERSION")).with_mcp_servers(self.tools.clone());
        self.run = Some(Run { session, process: Some(process), _reader: reader });
        self.flush();
        self.status_changed(cx);
    }

    /// The keys to this pane: after a pick or a restart, never at a restore, where the active
    /// pane keeps them.
    fn take_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Failed, it draws no composer: the keys stay where they are (on Restart, to try again).
        if self.failed.is_some() {
            return;
        }
        let target = self.focus_target(cx);
        window.focus(&target, cx);
    }

    /// The agent's lines, and its end.
    fn take(&mut self, batch: Vec<Io>, cx: &mut Context<Self>) {
        let Some(run) = &mut self.run else { return };
        for io in batch {
            match io {
                Io::Line(line) => run.session.receive(&line),
                Io::Exited(why) => {
                    run.session.exited(&why);
                    run.process = None;
                }
            }
        }
        self.flush();
        self.status_changed(cx);
        cx.notify();
    }

    /// Writes what the session has to say to the agent.
    fn flush(&mut self) {
        let Some(run) = &mut self.run else { return };
        let lines = run.session.take_out();
        if let Some(process) = &run.process {
            for line in lines {
                process.send(line);
            }
        }
        // An ended session (a stop, an agent it cannot talk to) ends the agent and its tree.
        if matches!(run.session.phase(), Phase::Ended(_)) {
            run.process = None;
        }
    }

    fn status_changed(&mut self, cx: &mut Context<Self>) {
        let status = self.status();
        if status != self.last_status {
            self.last_status = status;
            cx.emit(AgentPaneEvent::Status);
        }
    }

    pub(crate) fn with_session(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Session)) {
        if let Some(run) = &mut self.run {
            f(&mut run.session);
            self.flush();
            self.status_changed(cx);
            cx.notify();
        }
    }

    /// Sends what the composer holds.
    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().to_string();
        if self.prompt(&text, cx) {
            self.composer.update(cx, |c, cx| c.set_text("", cx));
        }
    }

    /// `text` as the next prompt; false when the agent takes none now (it works, or none runs).
    pub(crate) fn prompt(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let mut sent = false;
        self.with_session(cx, |s| sent = s.prompt(text));
        if sent {
            self.follow = true;
            // A new turn: its first Stop is no double click of the last one.
            self.stopped = None;
        }
        sent
    }

    /// A press on option `option` of ask `number`; none counts in the first moment of an ask, nor
    /// while the window is not in front: the click that brings it there reaches the button (#919).
    pub(crate) fn press(
        &mut self,
        number: u64,
        option: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active()
            || self.front_ask.is_some_and(|(_, at)| at.elapsed() < ASK_GUARD)
        {
            return;
        }
        self.with_session(cx, |s| s.answer(number, option));
        // Its button went with the ask: the keys go back to the composer.
        self.take_focus(window, cx);
    }

    /// The window came to the front: the ask in front waits as one that just came up (#919).
    pub(crate) fn window_activated(&mut self) {
        if let Some((number, _)) = self.front_ask {
            self.front_ask = Some((number, Instant::now()));
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.stopped.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.stopped = Some(Instant::now());
        self.with_session(cx, Session::cancel);
    }

    pub(crate) fn pick(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(AgentPaneEvent::Save(leaf_state(Some(id))));
        self.start(id, window, cx);
        self.take_focus(window, cx);
        cx.notify();
    }

    /// Esc stops the turn, or the start (Enter sends: the composer submits).
    fn composer_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let turn =
            matches!(self.status(), Some(Status::Starting | Status::Working | Status::Waiting));
        if e.keystroke.key == "escape" && turn {
            cx.stop_propagation();
            self.cancel(cx);
        }
    }

    fn on_scroll(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = e.delta.pixel_delta(px(20.0)).y;
        if dy > px(0.0) {
            // Up: the user reads back.
            self.follow = false;
        } else {
            let max = self.scroll.max_offset().y;
            let at = -self.scroll.offset().y;
            self.follow = at - dy >= max - px(24.0);
        }
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&index) {
            self.open.insert(index);
        }
        cx.notify();
    }
}

impl Focusable for AgentPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AgentPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let root = div()
            .id("agent-pane")
            .key_context("AgentPane")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            .text_color(hsla(t.text))
            .text_size(px(tokens::UI_FONT_SM))
            .font_family(ui_font())
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.emit(AgentPaneEvent::Activate);
                }),
            );
        if self.agent.is_none() {
            // Nothing to pick until the first lookup answered (a named agent starts then).
            let chooser = (!self.choices.is_empty()).then(|| self.render_chooser(&t, cx));
            return root.on_key_down(cx.listener(Self::chooser_key)).children(chooser);
        }
        let revision = self.run.as_ref().map_or(0, |r| r.session.transcript().revision());
        if revision != self.seen_revision {
            self.seen_revision = revision;
            if self.follow {
                self.scroll.scroll_to_bottom();
            }
        }
        let body = self.render_body(&t, window, cx);
        root.child(body).children(self.render_footer(&t, cx))
    }
}

impl AgentPane {
    /// 1 to 9 pick the agents that can start, in their order.
    fn chooser_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let Some(n) = k.key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) else { return };
        let id = self.choices.iter().filter(|c| c.launch.is_some()).nth(n - 1).map(|c| c.id);
        if let Some(id) = id {
            cx.stop_propagation();
            self.pick(id, window, cx);
        }
    }

    /// The agents that can start, numbered, then those not installed under one fold.
    fn render_chooser(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (ready, missing): (Vec<&Choice>, Vec<&Choice>) =
            self.choices.iter().partition(|c| c.launch.is_some());
        let row = |id: &'static str, label: &'static str, hint: String| {
            div()
                .id(("agent-choice", id_hash(id)))
                .debug_selector(move || format!("agent-choice-{id}"))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
                .border_1()
                .border_color(hsla(t.border))
                .child(icon(icons::acp_icon(Some(id)), 14.0).text_color(hsla(t.text_faint)))
                .child(div().flex_1().child(label))
                .child(div().text_color(hsla(t.text_faint)).child(hint))
        };
        let ready = ready.iter().enumerate().map(|(i, c)| {
            let id = c.id;
            let hint = if i < 9 { (i + 1).to_string() } else { String::new() };
            row(id, c.label, hint)
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)).border_color(hsla(t.border_active)))
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| this.pick(id, window, cx)),
                )
                .into_any_element()
        });
        let fold = (!missing.is_empty()).then(|| {
            div()
                .id("agent-missing")
                .debug_selector(|| "agent-missing".into())
                .flex()
                .items_center()
                .gap(px(4.0))
                .mt(px(4.0))
                .cursor_pointer()
                .text_color(hsla(t.text_faint))
                .hover(|s| s.text_color(hsla(t.text_dim)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.show_missing = !this.show_missing;
                    cx.notify();
                }))
                .child(chevron(self.show_missing, t))
                .child(format!("Not installed ({})", missing.len()))
        });
        let missing = missing.iter().filter(|_| self.show_missing).map(|c| {
            let tip = format!("Install: {}", c.install);
            let faded = row(c.id, c.label, String::new()).opacity(0.55);
            Tip::new(("agent-choice-tip", id_hash(c.id)), tip, faded).into_any_element()
        });
        div().size_full().flex().items_center().justify_center().child(
            div()
                .w(px(320.0))
                .max_w(relative(0.9))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .mb(px(6.0))
                        .text_size(px(tokens::UI_FONT_MD))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Pick an agent"),
                )
                .children(ready)
                .children(fold)
                .children(missing),
        )
    }

    fn render_body(
        &mut self,
        t: &ChromeTheme,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let mut items: Vec<AnyElement> = Vec::new();
        if let Some(why) = &self.failed {
            items.push(notice(why, true, t).into_any_element());
        }
        if let Some(run) = &self.run {
            let session = &run.session;
            // Counted from the session's start: `open` must not slide when the oldest entries go.
            let first = session.transcript().dropped();
            let mut parsed = std::mem::take(&mut self.parsed);
            parsed.retain(|n, _| *n >= first);
            for (i, entry) in session.transcript().entries().iter().enumerate() {
                items.push(self.render_entry(first + i, entry, &mut parsed, t, cx));
            }
            self.parsed = parsed;
            if let Some(text) = session.waiting_prompt() {
                items.push(user_bubble(text, t).into_any_element());
            }
            match session.phase() {
                Phase::Starting => items.push(dim_line("Starting…", t).into_any_element()),
                Phase::SignIn => {
                    items.push(self.render_sign_in(session.auth_methods(), t, cx));
                }
                Phase::Working if session.ask().is_none() => {
                    items.push(dim_line("Working…", t).into_any_element());
                }
                Phase::Ended(why) => items.push(notice(why, true, t).into_any_element()),
                _ => {}
            }
            if let Some(ask) = session.ask() {
                if self.front_ask.map(|(n, _)| n) != Some(ask.number) {
                    self.front_ask = Some((ask.number, Instant::now()));
                }
                // A question keeps the default font, whatever the theme sets (#997).
                let card = manifold_ui::in_plain_font(|| self.render_ask(ask, cx));
                items.push(manifold_ui::plain_font(card).into_any_element());
            }
        }
        let list = div().flex().flex_col().gap(px(10.0)).px(px(14.0)).py(px(12.0)).children(items);
        div()
            .id("agent-body")
            .flex_1()
            .min_h(px(0.0))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(ScrollArea::new("agent-scroll", &self.scroll).child(list))
    }

    fn render_entry(
        &self,
        i: usize,
        entry: &Entry,
        parsed: &mut Parsed,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match entry {
            Entry::User(text) => user_bubble(text, t).into_any_element(),
            Entry::Agent { text, .. } => {
                let copy = text.clone();
                div()
                    .group("agent-msg")
                    .relative()
                    .child(markdown_body(i, blocks(parsed, i, text), t))
                    .child(
                        div()
                            .id(("agent-copy", i))
                            .absolute()
                            .top(px(-4.0))
                            .right(px(0.0))
                            .px(px(6.0))
                            .rounded(manifold_ui::rpx(4.0))
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint))
                            .bg(hsla(t.bg))
                            .cursor_pointer()
                            .opacity(0.0)
                            .group_hover("agent-msg", |s| s.opacity(1.0))
                            .hover(|s| s.text_color(hsla(t.text)))
                            .on_click(move |_, _, cx: &mut App| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                            })
                            .child("Copy"),
                    )
                    .into_any_element()
            }
            Entry::Thought { text, .. } => {
                let open = self.open.contains(&i);
                let head = div()
                    .id(("agent-thought", i))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .text_color(hsla(t.text_faint))
                    .hover(|s| s.text_color(hsla(t.text_dim)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(i, cx)))
                    .child(chevron(open, t))
                    .child("Thinking");
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(head)
                    .when(open, |d| {
                        d.child(
                            div()
                                .pl(px(16.0))
                                .italic()
                                .text_color(hsla(t.text_dim))
                                .whitespace_normal()
                                .child(text.clone()),
                        )
                    })
                    .into_any_element()
            }
            Entry::Tool(call) => self.render_tool(i, call, t, cx),
            Entry::Notice { text, error } => notice(text, *error, t).into_any_element(),
        }
    }

    fn render_tool(
        &self,
        i: usize,
        call: &ToolCall,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.open.contains(&i);
        let has_body = !call.content.is_empty();
        let (word, colour) = tool_status(call.status, t);
        let kind = kind_label(call.kind);
        let title = if call.title.is_empty() { kind } else { &call.title };
        // "Edit" before "Edit a.rs" says it twice.
        let said = title.to_lowercase().starts_with(&kind.to_lowercase());
        let head = div()
            .id(("agent-tool", i))
            .debug_selector(move || format!("agent-tool-{i}"))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(6.0))
            .when(has_body, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(hsla(t.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(i, cx)))
            })
            .child(div().flex_none().w(px(12.0)).child(if has_body {
                chevron(open, t).into_any_element()
            } else {
                div().into_any_element()
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(if said { "" } else { kind }),
            )
            .child(
                cut_text(("agent-tool-title", i), title.to_owned())
                    .flex_1()
                    .font_family(mono_font())
                    .text_size(px(tokens::UI_FONT_XS)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(colour))
                    .child(word),
            );
        div()
            .flex()
            .flex_col()
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg_elev))
            .overflow_hidden()
            .child(head)
            .when(open, |d| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(hsla(t.border))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .p(px(8.0))
                        .id(("agent-tool-open", i))
                        .children(call.content.iter().enumerate().map(|(n, c)| tool_body(n, c, t))),
                )
            })
            .into_any_element()
    }

    fn render_ask(&self, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        // #815: a question for a yes keeps the base theme's colours under a theme file.
        let base = crate::theme::asking_chrome(cx);
        let t = &base;
        let number = ask.number;
        let buttons = ask.options.iter().enumerate().map(|(i, o)| {
            let option = o.id.clone();
            let variant = match o.kind {
                OptionKind::AllowOnce => ButtonVariant::Primary,
                OptionKind::AllowAlways => ButtonVariant::Standard,
                OptionKind::RejectOnce | OptionKind::RejectAlways => ButtonVariant::Ghost,
            };
            let this = cx.weak_entity();
            Button::new(("agent-ask-option", i), o.name.clone())
                .chrome(base)
                .variant(variant)
                .size(Size::Compact)
                .on_press(move |_, window, cx| {
                    let _ = this.update(cx, |pane, cx| pane.press(number, &option, window, cx));
                })
        });
        // What it acts on, a file or a command, in full up to its cap: the title is the agent's own
        // words, and the kind ours.
        let detail = ask.detail.clone().map(|detail| {
            div()
                .font_family(mono_font())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .whitespace_normal()
                .child(detail)
        });
        // The buttons' ids under the ask's own: the next ask's inherit no focus from these.
        // Its tint lies on the base's background, not the pane's.
        let card = div()
            .id(("agent-ask", number))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .border_1()
            .border_color(hsla(t.warning))
            .bg(hsla(t.warning.with_alpha(0.08)))
            .child(
                div()
                    .debug_selector(move || format!("agent-ask-head-{number}"))
                    .flex()
                    .gap(px(6.0))
                    .child(div().flex_none().text_color(hsla(t.warning)).child("Allow?"))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(kind_label(ask.kind)),
                    )
                    .child(
                        cut_text(("agent-ask-title", number), ask.title.clone())
                            .chrome(base)
                            .flex_1()
                            .font_family(mono_font())
                            .text_size(px(tokens::UI_FONT_XS)),
                    ),
            )
            .children(detail)
            .child(div().flex().flex_wrap().gap(px(6.0)).children(buttons));
        div()
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .bg(hsla(t.bg))
            .text_color(hsla(t.text))
            .font_family(manifold_ui::ui_font())
            .child(card)
            .into_any_element()
    }

    fn render_sign_in(
        &self,
        methods: &[AuthMethod],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let buttons = methods.iter().map(|m| {
            let method = m.id.clone();
            let this = cx.weak_entity();
            let button = Button::new(("agent-auth", id_hash(&m.id)), m.name.clone())
                .size(Size::Compact)
                .on_press(move |_, _, cx| {
                    let method = method.clone();
                    let _ =
                        this.update(cx, |pane, cx| pane.with_session(cx, |s| s.sign_in(&method)));
                });
            match &m.description {
                Some(d) => Tip::new(("agent-auth-tip", id_hash(&m.id)), d.clone(), button)
                    .into_any_element(),
                None => button.into_any_element(),
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .border_1()
            .border_color(hsla(t.border))
            .child(div().child("Sign in to continue"))
            .child(div().flex().flex_wrap().gap(px(6.0)).children(buttons))
            .into_any_element()
    }

    /// The plan, the composer and its buttons; after the agent ended, its restart.
    fn render_footer(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let agent = self.agent?;
        let ended = matches!(self.status(), Some(Status::Ended));
        let footer = div().flex_none().flex().flex_col().gap(px(8.0)).px(px(12.0)).pb(px(10.0));
        if ended {
            let restart = Button::new("agent-restart", "Restart").size(Size::Compact).on_press(
                cx.listener(move |this, _, window, cx| {
                    // Looked up again: a Restart after installing it finds it. The keys wait on
                    // the pane until the agent starts, then go to its composer.
                    window.focus(&this.focus, cx);
                    this.look_up(Some(agent.into()), window, cx);
                }),
            );
            let pick = Button::new("agent-other", "Other agent")
                .variant(ButtonVariant::Ghost)
                .size(Size::Compact)
                .on_press(cx.listener(|this, _, window, cx| {
                    this.run = None;
                    this.agent = None;
                    this.failed = None;
                    this.look_up(None, window, cx);
                    cx.emit(AgentPaneEvent::Save(leaf_state(None)));
                    this.status_changed(cx);
                    cx.notify();
                }));
            return Some(footer.child(div().flex().gap(px(6.0)).child(restart).child(pick)));
        }
        let session = self.run.as_ref().map(|r| &r.session);
        let working =
            matches!(self.status(), Some(Status::Starting | Status::Working | Status::Waiting));
        // A plan done stays only while its turn runs.
        let plan = session.map(|s| s.transcript().plan()).filter(|p| {
            !p.is_empty() && (working || p.iter().any(|e| e.status != PlanStatus::Completed))
        });
        let empty = self.composer.read(cx).text().trim().is_empty();
        let action = if working {
            Button::new("agent-stop", "Stop")
                .size(Size::Compact)
                .on_press(cx.listener(|this, _, _, cx| this.cancel(cx)))
        } else {
            Button::new("agent-send", "Send")
                .variant(ButtonVariant::Primary)
                .size(Size::Compact)
                .disabled(empty)
                .on_press(cx.listener(|this, _, _, cx| this.send(cx)))
        };
        let mode = session.and_then(|s| {
            let current = s.transcript().mode()?;
            (s.modes().len() > 1).then(|| {
                let name = s.modes().iter().find(|m| m.id == current).map_or(current, |m| &m.name);
                self.render_mode(name.to_owned(), t, cx)
            })
        });
        let usage = session.and_then(|s| s.transcript().usage()).map(|(used, size)| {
            let pct = used.saturating_mul(100).checked_div(size).unwrap_or(0).min(100);
            div()
                .text_color(hsla(t.text_faint))
                .text_size(px(tokens::UI_FONT_XS))
                .child(format!("Ctx {pct}%"))
        });
        let box_ = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg_elev))
            .capture_key_down(cx.listener(Self::composer_key))
            .child(
                div()
                    .max_h(px(160.0))
                    .min_h(px(36.0))
                    .overflow_hidden()
                    .child(self.composer.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children(mode)
                    .child(div().flex_1())
                    .children(usage)
                    .child(action),
            );
        Some(footer.children(plan.map(|p| plan_box(p, t))).child(box_))
    }

    fn render_mode(&self, name: String, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        div()
            .id("agent-mode")
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Left))
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .rounded(manifold_ui::rpx(4.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
            .child(name)
            .child(icon(icons::CHEVRON, 10.0))
            .on_click(move |e: &ClickEvent, window, cx| {
                let Some(pane) = this.upgrade() else { return };
                let session = pane.read(cx).run.as_ref().map(|r| &r.session);
                let modes = session.map(|s| s.modes().to_vec()).unwrap_or_default();
                let current = session.and_then(|s| s.transcript().mode()).map(str::to_owned);
                let items = modes
                    .into_iter()
                    .map(|m| {
                        let pane = pane.downgrade();
                        // ✓ on the mode the agent is in (#583).
                        let on = current.as_deref() == Some(m.id.as_str());
                        MenuItem::item(m.name.clone(), move |_, cx| {
                            let _ =
                                pane.update(cx, |p, cx| p.with_session(cx, |s| s.set_mode(&m.id)));
                        })
                        .current(on)
                    })
                    .collect();
                manifold_ui::open_dropdown_above(
                    window,
                    cx,
                    MenuFamily::Floating,
                    e.position(),
                    items,
                );
            })
            .into_any_element()
    }
}

/// Back in the queue once, behind what waits (input, a frame).
async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            return std::task::Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await
}

fn id_hash(s: &str) -> usize {
    s.bytes().fold(5381usize, |h, b| h.wrapping_mul(33) ^ usize::from(b))
}

/// Open (down) or folded (right); in the text's colour around it.
fn chevron(open: bool, t: &ChromeTheme) -> gpui::Svg {
    let c = icon(icons::CHEVRON, 10.0).text_color(hsla(t.text_faint));
    if open {
        c
    } else {
        let quarter = gpui::radians(-std::f32::consts::FRAC_PI_2);
        c.with_transformation(gpui::Transformation::rotate(quarter))
    }
}

fn kind_label(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edit",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Search => "Search",
        ToolKind::Execute => "Run",
        ToolKind::Think => "Think",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        ToolKind::Other => "Tool",
    }
}

fn tool_status(status: ToolStatus, t: &ChromeTheme) -> (&'static str, Rgba) {
    match status {
        ToolStatus::Pending => ("Pending", t.text_faint),
        ToolStatus::InProgress => ("Running", t.state(manifold_pulse::Status::Working.color())),
        ToolStatus::Completed => ("Done", t.text_dim),
        ToolStatus::Failed => ("Failed", t.danger),
        ToolStatus::Cancelled => ("Cancelled", t.text_faint),
    }
}

fn user_bubble(text: &str, t: &ChromeTheme) -> Div {
    div().flex().justify_end().child(
        div()
            .max_w(relative(0.85))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(manifold_ui::rpx(8.0))
            .bg(hsla(t.accent.with_alpha(0.16)))
            .whitespace_normal()
            .child(text.to_owned()),
    )
}

fn dim_line(text: &'static str, t: &ChromeTheme) -> Div {
    div().text_color(hsla(t.text_faint)).child(text)
}

fn notice(text: &str, error: bool, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .justify_center()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(if error { t.danger } else { t.text_faint }))
        .child(text.to_owned())
}

fn plan_box(plan: &[PlanEntry], t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
        .border_1()
        .border_color(hsla(t.border))
        .text_size(px(tokens::UI_FONT_XS))
        .children(plan.iter().map(|p| {
            let (mark, colour) = match p.status {
                PlanStatus::Completed => ("●", t.text_faint),
                PlanStatus::InProgress => ("◐", t.text),
                PlanStatus::Pending => ("○", t.text_dim),
            };
            div()
                .flex()
                .gap(px(6.0))
                .text_color(hsla(colour))
                .child(div().flex_none().child(mark))
                .child(div().flex_1().min_w(px(0.0)).child(p.content.clone()))
        }))
}

/// One part of a tool call: its output, its diff, or the terminal it names.
fn tool_body(n: usize, content: &ToolContent, t: &ChromeTheme) -> AnyElement {
    let code = || {
        div()
            .id(("agent-tool-body", n))
            .overflow_x_scroll()
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(relative(1.45))
    };
    match content {
        ToolContent::Text(text) => {
            let (shown, more) = first_lines(text, MAX_TOOL_LINES);
            code()
                .text_color(hsla(t.text_dim))
                .child(
                    div()
                        .whitespace_nowrap()
                        .children(shown.lines().map(|l| div().child(l.to_owned()))),
                )
                .when(more > 0, |d| {
                    let more = format!("… {more} more lines");
                    d.child(div().text_color(hsla(t.text_faint)).child(more))
                })
                .into_any_element()
        }
        ToolContent::Diff { path, old, new } => {
            let rows = diff_rows(old.as_deref().unwrap_or(""), new);
            let total = rows.len();
            let add = t.added;
            let shown = rows.into_iter().take(MAX_TOOL_LINES).map(|(mark, line)| {
                let colour = match mark {
                    '+' => add,
                    '-' => t.danger,
                    _ => t.text_dim,
                };
                div().text_color(hsla(colour)).child(format!("{mark} {line}"))
            });
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(path.clone()),
                )
                .child(code().child(div().whitespace_nowrap().children(shown)))
                .when(total > MAX_TOOL_LINES, |d| {
                    d.child(
                        div()
                            .text_color(hsla(t.text_faint))
                            .child(format!("… {} more lines", total - MAX_TOOL_LINES)),
                    )
                })
                .into_any_element()
        }
        ToolContent::Terminal(_) => {
            div().text_color(hsla(t.text_faint)).child("Terminal output").into_any_element()
        }
    }
}

/// The first `max` lines of `text`, and how many more there are.
fn first_lines(text: &str, max: usize) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines.iter().take(max).copied().collect::<Vec<_>>().join("\n");
    (shown, lines.len().saturating_sub(max))
}

/// A line diff of `old` to `new`: the common start and end as context, the middle as removed and
/// added. Enough for an agent's edit, which is one region; no LCS over a whole file.
fn diff_rows(old: &str, new: &str) -> Vec<(char, String)> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail =
        a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let mut rows = Vec::new();
    // At most three lines of context on each side.
    let ctx_start = head.saturating_sub(3);
    rows.extend(a[ctx_start..head].iter().map(|l| (' ', (*l).to_owned())));
    rows.extend(a[head..a.len() - tail].iter().map(|l| ('-', (*l).to_owned())));
    rows.extend(b[head..b.len() - tail].iter().map(|l| ('+', (*l).to_owned())));
    let after = &a[a.len() - tail..];
    rows.extend(after.iter().take(3).map(|l| (' ', (*l).to_owned())));
    rows
}

/// Entry `n`'s text as Markdown blocks, read again only when it grew.
fn blocks<'a>(parsed: &'a mut Parsed, n: usize, text: &str) -> &'a [Block] {
    if !parsed.get(&n).is_some_and(|(len, _)| *len == text.len()) {
        parsed.insert(n, (text.len(), markdown::parse(text)));
    }
    &parsed[&n].1
}

/// The agent's answer as Markdown (the Memory preview's subset), its links to the browser.
pub(crate) fn markdown_body(i: usize, blocks: &[Block], t: &ChromeTheme) -> gpui::Stateful<Div> {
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
    use super::*;

    #[test]
    fn a_diff_shows_the_changed_region_with_some_context() {
        let old = "a\nb\nc\nd\ne\nf\ng";
        let new = "a\nb\nc\nd\nE\nf\ng";
        assert_eq!(
            diff_rows(old, new),
            [
                (' ', "b".into()),
                (' ', "c".into()),
                (' ', "d".into()),
                ('-', "e".into()),
                ('+', "E".into()),
                (' ', "f".into()),
                (' ', "g".into()),
            ]
        );
        // A new file: all added.
        assert_eq!(diff_rows("", "x\ny"), [('+', "x".into()), ('+', "y".into())]);
        assert!(diff_rows("same", "same").iter().all(|(m, _)| *m == ' '));
    }

    #[test]
    fn an_answer_is_read_as_markdown_once_until_it_grows() {
        // What the cache holds for a text of this length is taken as it is, not parsed again.
        let cached = vec![Block::Rule];
        let mut parsed = Parsed::from([(3, ("**hi**".len(), cached.clone()))]);
        assert_eq!(blocks(&mut parsed, 3, "**hi**"), cached);
        assert_eq!(blocks(&mut parsed, 3, "**hi** there"), markdown::parse("**hi** there"));
    }

    #[gpui::test]
    fn the_agents_not_installed_wait_under_one_fold(cx: &mut gpui::TestAppContext) {
        cx.update(manifold_ui::init);
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let raw = serde_json::json!({});
            AgentPane::new(&raw, PathBuf::from("/tmp"), Vec::new(), Vec::new(), window, cx)
        });
        // The PATH lookup answers first; then a list of known shape, installed and not mixed.
        cx.run_until_parked();
        let choice = |id: &'static str, installed: bool| Choice {
            id,
            label: id,
            launch: installed.then_some(Start::Demo),
            install: "npm i -g it",
        };
        cx.update(|window, cx| {
            window.activate_window();
            pane.update(cx, |p, _| {
                p.offer(vec![
                    choice("a", true),
                    choice("b", false),
                    choice("c", true),
                    choice("d", false),
                ]);
            });
        });
        let tops = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            [
                "agent-choice-a",
                "agent-choice-c",
                "agent-missing",
                "agent-choice-b",
                "agent-choice-d",
            ]
            .map(|s| cx.debug_bounds(s).map(|b| b.top()))
        };
        let click_fold = |cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds("agent-missing").expect("the fold is drawn");
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        // Folded: the installed ones in their order, then the fold, nothing under it.
        let [a, c, fold, b, d] = tops(cx);
        let (a, c, fold) = (a.expect("a"), c.expect("c"), fold.expect("the fold"));
        assert!(a < c && c < fold);
        assert_eq!((b, d), (None, None));
        // A click unfolds them below it, in their order; another folds them again.
        click_fold(cx);
        let [_, _, fold, b, d] = tops(cx);
        let (fold, b, d) = (fold.expect("the fold"), b.expect("b"), d.expect("d"));
        assert!(fold < b && b < d);
        click_fold(cx);
        let [.., b, d] = tops(cx);
        assert_eq!((b, d), (None, None));
        // Nothing installed (a release build without agents): they are listed unfolded at once,
        // and the fold still closes.
        cx.update(|_, cx| {
            pane.update(cx, |p, _| p.offer(vec![choice("b", false), choice("d", false)]))
        });
        let [a, c, fold, b, d] = tops(cx);
        assert_eq!((a, c), (None, None));
        let (fold, b, d) = (fold.expect("the fold"), b.expect("b"), d.expect("d"));
        assert!(fold < b && b < d);
        click_fold(cx);
        let [.., b, d] = tops(cx);
        assert_eq!((b, d), (None, None));
    }

    #[test]
    fn long_output_is_cut_to_its_first_lines() {
        let text = (1..=50).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let (shown, more) = first_lines(&text, 40);
        assert_eq!(shown.lines().count(), 40);
        assert_eq!(more, 10);
        assert_eq!(first_lines("one", 40), ("one".into(), 0));
    }
}
