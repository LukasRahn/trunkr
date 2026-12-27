//! What a pane's agent has to say and to be told beside its state: the tooltip of the pane's
//! header, and in its menu the model (`/model` typed into the pane) and the queue. A queued prompt
//! is delivered by the Pulse hook at the agent's Stop, never typed into the pty
//! (`trunkr_pulse::queue`), so model and queue are Claude Code's alone.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Instant, SystemTime};

use gpui::{App, Context, Pixels, Point, Task, Window};
use trunkr_core::claude_models::{MODEL_CHOICES, ModelChoice, label_for_model, plan_readout};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{self, PaneId};
use trunkr_core::session::Conversation;
use trunkr_core::sftp::visible_name;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::context::{ContextSchedule, context_readout};
use trunkr_pulse::send::Route;
use trunkr_pulse::state::{TipFacts, tip};
use trunkr_pulse::usage::plan::plan_reading_fresh;
use trunkr_pulse::{Agent, PulseInfo, Status, queue};
use trunkr_ui::{
    CheckText, MenuFamily, MenuItem, PromptOptions, flash, flash_refused, mono_ms, open_dropdown,
    prompt,
};

use super::Workspace;
use super::agent_place::AgentPlace;
use super::conversation::CodexTurn;
use super::projects::shown_folder;
use super::send::{Delivered, Put};
use crate::icons;

/// A queued prompt in the queue menu: its first line, cut beyond this.
const QUEUE_ITEM_CHARS: usize = 60;
/// A queued prompt's tooltip shows this much of it.
const QUEUE_TIP_CHARS: usize = 600;

/// What the workspace keeps of a pane's agent beside its status.
#[derive(Default)]
pub(super) struct PaneAgent {
    /// The model's label (`currentModel`): from the status that reported one, or from a switch
    /// here. Latched: it may go stale when the user types `/model` in the pane.
    pub(super) model: Option<String>,
    /// Its queued prompts, as last read.
    queued: Vec<queue::Entry>,
    /// The reads of the queue started so far: only the latest one's answer is taken, so a read
    /// from before a removal cannot bring the removed prompt back.
    queue_reads: u64,
    /// When its session's context fill is read, and the reading its header's tooltip shows.
    pub(super) context: ContextSchedule,
    /// The conversation the session snapshot records for it, for a resume at the next start: it
    /// follows whether the agent is still in the pane ([`super::conversation`]).
    pub(super) remembered: Option<Thread>,
    /// The conversation that waits in it, as its program did not start (its folder, its account or
    /// a yes is missing): the snapshot records it too, until the pane is in another one. Apart
    /// from the one it is in: no status and no watch takes this one for over.
    pub(super) waits: Option<Thread>,
    /// The same for a Claude Code in a server's folder ([`Workspace::follow_there`]): the tmux session
    /// it runs in, as nothing there says which conversation it is in.
    pub(super) there: Option<String>,
    /// What the conversation before that one was about, while the terminal's title still says so.
    pub(super) over: Option<String>,
    /// Where that conversation began, and when this pane was first seen in it.
    pub(super) began: Option<(Instant, PathBuf)>,
    /// What its agent calls that conversation ([`super::titles`]).
    pub(super) title: Option<String>,
    /// Somebody looks for that title.
    pub(super) title_watched: bool,
    /// So does this, since its terminal said a topic ([`Workspace::topic_said`]).
    pub(super) topic_look: Option<Task<()>>,
    /// It named the pane while nobody knew its conversation: the name is about the next one that
    /// is known.
    pub(super) named_itself: bool,
    /// The turn its Codex is in.
    pub(super) codex_turn: Option<CodexTurn>,
    /// When its last one began.
    pub(super) codex_began: Option<SystemTime>,
    /// Somebody looks whether it still runs ([`Workspace::watch_end`]).
    pub(super) end_watched: bool,
    /// Where it works, for its tab ([`super::agent_place`]).
    pub(super) place: AgentPlace,
    /// What of the Library it loaded when it started, once that changed since.
    pub(super) had: Option<super::library::Loads>,
    /// The Claude session the hook was told the pane is in, once it was told
    /// ([`Workspace::tell_hook`]).
    told: Option<Option<String>>,
}

impl PaneAgent {
    /// A pane whose start resumed `session`: it remembers that one from the start, since no status
    /// reaches it before the user's first prompt, and a quit before that must still find it.
    pub(super) fn resuming(session: Option<Thread>, folder: &Path) -> PaneAgent {
        let mut agent = PaneAgent::default();
        agent.on(session, folder.to_path_buf());
        agent
    }

    /// Its program did not start: the conversation it was to go on with waits.
    pub(super) fn not_started(&mut self) {
        self.waits = self.remembered.take().or(self.waits.take());
        self.began = None;
    }

    /// The conversation its name and its worktree's can be about.
    pub(super) fn conversation(&self) -> Option<Conversation> {
        let there = || Some((Agent::Claude.name().to_owned(), self.there.clone()?));
        let thread = self.remembered.as_ref();
        thread.map(|thread| (thread.agent.name().to_owned(), thread.id.clone())).or_else(there)
    }

    /// The pane is in conversation `thread` from now on, which began in `folder`.
    pub(super) fn on(&mut self, thread: Option<Thread>, folder: PathBuf) {
        if thread.is_some() {
            self.waits = None;
        }
        self.began = thread.is_some().then(|| (Instant::now(), folder));
        self.remembered = thread;
        self.title = None;
    }
}

impl Workspace {
    /// What pane `pane`'s header says on hover ([`tip`]): its `name` where the header cuts it, and
    /// all that the header leaves out.
    pub(super) fn header_tip(&self, pane: PaneId, name: Option<String>, cx: &App) -> String {
        let place = self.place_label(pane, cx);
        // A loose tab goes by its pane's name, which the header already says.
        let place = (place != *self.pane_label(pane, cx)).then_some(place);
        let mut facts = TipFacts { name, place, ..TipFacts::default() };
        let Some(p) = self.panes.get(&pane) else { return tip(&facts) };
        let view = p.view.read(cx);
        let info = view.pulse();
        let held = self.held_ms(pane, mono_ms()).unwrap_or(0);
        facts.state = self.pane_state(pane, cx).map(|state| (state, held));
        facts.doing = self.pane_doing(pane, cx);
        facts.queued = self.queued(pane).count();
        if p.launch.ssh.is_some() {
            facts.connection = Some(p.ssh_label.clone().unwrap_or_else(|| "ssh".into()));
            facts.folder = p.launch.ssh_folder.as_deref().map(visible_name);
            let there = p.launch.server_place();
            facts.ends_with_it =
                there.is_some_and(|at| crate::servers::has_no_tmux(&at.profile, cx));
        } else {
            // The program in the pane says it, so it may hold what would draw lines of its own.
            let folder = p.git.works_in(&p.cwd).to_string_lossy();
            facts.folder = Some(shown_folder(&folder));
        }
        let Some(agent) = self.agent_of(pane, cx) else { return tip(&facts) };
        facts.agent = Some(agent.name.to_owned());
        if p.launch.ssh.is_none() {
            facts.account = self.account_value(pane, cx);
            facts.trouble = self.account_trouble(pane, cx);
        }
        // The rest is Claude Code's, on this machine: only that says it.
        if agent.id == Agent::Claude.name() && p.launch.ssh.is_none() {
            facts.model = p.agent.model.clone();
            facts.context = p.agent.context.reading.as_ref().map(context_readout);
            facts.plan = info.and_then(|i| fresh_plan(i, view.status_at(), epoch_now_ms()));
        }
        tip(&facts)
    }

    /// A status for `pane`'s agent: the model it reported, its queue read again (the hook takes
    /// one at each Stop), and its context fill when the schedule says so.
    pub(super) fn agent_status(&mut self, pane: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if let Some(label) = info.model.as_deref().and_then(label_for_model) {
            p.agent.model = Some(label);
        }
        self.follow_conversation(pane, info, cx);
        self.follow_there(pane, info, cx);
        self.title_from_status(pane, info, cx);
        self.refresh_queue(pane, cx);
        self.context_status(pane, info, cx);
    }

    /// Tells the hook which Claude session `pane` is in, once that changed: a `claude` its agent
    /// starts takes none of the pane's queued prompts then.
    pub(super) fn tell_hook(&mut self, pane: PaneId) {
        let Some(root) = self.launcher.queue_root() else { return };
        let Some(agent) = self.panes.get_mut(&pane).map(|p| &mut p.agent) else { return };
        let thread = agent.remembered.as_ref().filter(|t| t.agent == Agent::Claude);
        let session = thread.map(|t| t.id.clone());
        if agent.told.as_ref() != Some(&session) {
            queue::note_session(&root, &layout::leaf_id(pane), session.as_deref());
            agent.told = Some(session);
        }
    }

    /// `pane` has a new shell: the session of the one before is not in it.
    pub(super) fn forget_told(&self, pane: PaneId) {
        if let Some(root) = self.launcher.queue_root() {
            queue::note_session(&root, &layout::leaf_id(pane), None);
        }
    }

    /// Reads `pane`'s queue again, off the UI thread.
    pub(super) fn refresh_queue(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(root) = self.launcher.queue_root() else { return };
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.agent.queue_reads += 1;
        let read_no = p.agent.queue_reads;
        cx.spawn(async move |this, cx| {
            let read = async move { queue::list(&root, &layout::leaf_id(pane)) };
            let queued = cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |ws, cx| {
                let Some(p) = ws.panes.get_mut(&pane) else { return };
                let changed = |entry: (&queue::Entry, &queue::Entry)| entry.0.name != entry.1.name;
                let was = &p.agent.queued;
                let news = was.len() != queued.len() || was.iter().zip(&queued).any(changed);
                if p.agent.queue_reads == read_no && news {
                    p.agent.queued = queued;
                    // The header and the row say how many wait.
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The prompts of the user's that wait in `pane`'s queue, as last read.
    fn queued(&self, pane: PaneId) -> impl Iterator<Item = &queue::Entry> {
        let queued = self.panes.get(&pane).map(|p| p.agent.queued.as_slice()).unwrap_or_default();
        queued.iter().filter(move |entry| !self.is_request(pane, &entry.name))
    }

    /// Whether prompt `entry` still waits in `pane`'s queue, as last read.
    pub(super) fn has_queued(&self, pane: PaneId, entry: &str) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.agent.queued.iter().any(|e| e.name == entry))
    }

    /// "2 queued", and what is, a line each; `None` while nothing waits.
    pub(super) fn queued_said(&self, pane: PaneId) -> Option<(usize, String)> {
        let lines: Vec<String> = self.queued(pane).map(|entry| first_line(&entry.text)).collect();
        (!lines.is_empty()).then(|| (lines.len(), lines.join("\n")))
    }

    /// The list a click on "2 queued" opens.
    pub(super) fn open_queue(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((items, _)) = self.queue_rows(pane, cx) {
            open_dropdown(window, cx, MenuFamily::Floating, at, items);
        }
    }

    /// The menu's "Model": every choice, the pane's own marked. Only while a live Claude session is
    /// in the pane, and not on an SSH pane: this app never types into one on its own.
    pub(super) fn model_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        let p = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        let info = p.view.read(cx).pulse()?;
        if info.agent != Agent::Claude || info.status == Status::Exited {
            return None;
        }
        let this = cx.entity().downgrade();
        let choice = |choice: &'static ModelChoice| {
            let this = this.clone();
            let pick = move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |ws, cx| ws.switch_model(pane, choice.alias, window, cx));
            };
            let current = p.agent.model.as_deref() == Some(choice.label);
            MenuItem::item(choice.label, pick).current(current)
        };
        let mut items: Vec<MenuItem> = MODEL_CHOICES.iter().map(choice).collect();
        items.extend([MenuItem::Separator, MenuItem::Note("For new chats too".into())]);
        let row = MenuItem::submenu("Model", items).icon(icons::MODEL);
        Some(match &p.agent.model {
            Some(model) => row.right(model.clone()),
            None => row,
        })
    }

    /// `switchModel`: typed into the pane, the menu shows the pick at once, the pane gets the
    /// keyboard back (out in its own window, the main window stays as it was, #610). When the
    /// pane's screen makes typing unsafe (#286), a flash says so instead.
    pub(super) fn switch_model(
        &mut self,
        pane: PaneId,
        alias: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another model may have a limit of its own: the pane is the user's.
        self.typed_at_limit(pane, window, cx);
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if p.view.read(cx).switch_model(alias) {
            let choice = MODEL_CHOICES.iter().find(|c| c.alias == alias);
            p.agent.model = choice.map(|c| c.label.to_owned());
        } else {
            flash_refused(window, cx, "Clear the prompt, then switch");
        }
        self.activate_unless_detached(pane, window, cx);
        cx.notify();
    }

    /// The menu's "Queue" ([`Self::queue_rows`]).
    pub(super) fn queue_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        let (items, count) = self.queue_rows(pane, cx)?;
        let row = MenuItem::submenu("Queue", items);
        Some(if count == 0 { row } else { row.right(count.to_string()) })
    }

    /// `pane`'s queue as it is now, and how many wait in it: "Add…", each prompt with an × that
    /// removes it (hover shows it whole, a click on it does nothing), then Clear. Adding is only for
    /// a live local Claude with the status on: the hook that delivers a prompt runs inside it.
    fn queue_rows(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<(Vec<MenuItem>, usize)> {
        let p = self.panes.get(&pane)?;
        let root = self.launcher.queue_root()?;
        let mut queued = queue::list(&root, &layout::leaf_id(pane));
        queued.retain(|entry| !self.is_request(pane, &entry.name));
        let claude = self.agent_of(pane, cx).is_some_and(|a| a.id == Agent::Claude.name());
        let live = p.launch.ssh.is_none() && p.view.read(cx).exit_code().is_none();
        let this = cx.entity().downgrade();
        let mut items = Vec::new();
        if claude && live && crate::pulse::enabled(cx) {
            let this = this.clone();
            let ask = move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |ws, cx| ws.ask_follow_up(pane, String::new(), window, cx));
            };
            let tip = "Sent when the agent finishes its turn, at once if it is at rest";
            items.push(MenuItem::item("Add\u{2026}", ask).tip(tip));
        }
        if !queued.is_empty() {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            for entry in &queued {
                let this = this.clone();
                let (root, name) = (root.clone(), entry.name.clone());
                let remove = move |_: &mut Window, cx: &mut App| {
                    if let Err(e) = queue::remove(&root, &layout::leaf_id(pane), &name) {
                        log::warn!("queue: pane {pane}: {e}");
                    }
                    let _ = this.update(cx, |ws, cx| ws.refresh_queue(pane, cx));
                };
                // The whole prompt on hover, cut where a pasted wall would outgrow the window.
                let text: String = entry.text.chars().take(QUEUE_TIP_CHARS).collect();
                let whole = text.len() == entry.text.len();
                let text = if whole { text } else { format!("{text}\u{2026}") };
                let item = MenuItem::item(first_line(&entry.text), |_, _| {}).inert().tip(text);
                items.push(item.removable(remove));
            }
            items.push(MenuItem::Separator);
            let clear = move |_: &mut Window, cx: &mut App| {
                queue::clear(&root, &layout::leaf_id(pane));
                let _ = this.update(cx, |ws, cx| ws.refresh_queue(pane, cx));
            };
            items.push(MenuItem::item("Clear queue", clear).danger());
        }
        (!items.is_empty()).then_some((items, queued.len()))
    }

    /// Asks for the agent's next prompt, `initial` in the field, and sends it: into the queue while
    /// the agent works, at once to one at rest, which no turn's end would hand it to. One that
    /// cannot take it now says why, over the dialog that still holds the text.
    fn ask_follow_up(
        &mut self,
        pane: PaneId,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rests = self.send_route(pane, cx) == Some(Route::Type);
        let (title, ok) = match rests {
            true => ("Prompt for this agent", "Send"),
            false => ("Prompt for when it is done", "Queue"),
        };
        let this = cx.entity().downgrade();
        let validate: CheckText = Rc::new(|text: &str| match text.is_empty() {
            true => Err("Write the prompt".into()),
            false => Ok(()),
        });
        let opts = PromptOptions {
            title: title.into(),
            initial: initial.into(),
            placeholder: "e.g. now run the tests and fix what fails".into(),
            ok_label: ok.into(),
            cancel_label: "Cancel".into(),
            validate: Some(validate),
        };
        prompt(window, cx, opts, move |text, window, cx| {
            let Some(text) = text else { return };
            let _ = this.update(cx, |ws, cx| ws.follow_up(pane, text, window, cx));
        });
    }

    fn follow_up(
        &mut self,
        pane: PaneId,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.deliver(pane, &text, Put::Send, window, cx) {
            // Its header says that it waits; a sent one stands in the pane.
            Ok(Delivered::Queued | Delivered::Sent) => {}
            Ok(Delivered::Inserted) => flash(window, cx, "Added to your own text there"),
            Err(why) => {
                self.ask_follow_up(pane, text, window, cx);
                flash_refused(window, cx, why);
            }
        }
    }

    /// The prompts of the user's that wait in `pane`'s queue now, oldest first.
    pub(super) fn queued_texts(&self, pane: PaneId) -> Vec<String> {
        let Some(root) = self.launcher.queue_root() else { return Vec::new() };
        let mut queued = queue::list(&root, &layout::leaf_id(pane));
        queued.retain(|entry| !self.is_request(pane, &entry.name));
        queued.into_iter().map(|entry| entry.text).collect()
    }

    /// Queues `texts` for `pane`, which comes back with them.
    pub(super) fn queue_again(&self, pane: PaneId, texts: &[String]) {
        let Some(root) = self.launcher.queue_root() else { return };
        for text in texts {
            if let Err(e) = queue::enqueue(&root, &layout::leaf_id(pane), text) {
                log::warn!("queue: pane {pane}: {e}");
            }
        }
    }

    /// A pane that closes never reaches another Stop: what it had queued goes with it, but for the
    /// texts a pane the user closed comes back with ([`super::Kept`]). Not on a restart (an account
    /// or target switch), which keeps the pane and its follow-ups.
    pub(super) fn drop_queue(&self, pane: PaneId) {
        if let Some(root) = self.launcher.queue_root() {
            queue::forget(&root, &layout::leaf_id(pane));
        }
    }
}

/// What of its plan `info`'s account has used, while that is fresh (#419): the hook sends a reading
/// under 15 minutes old, and it ages from its status on, as on the account cards.
fn fresh_plan(info: &PulseInfo, status_at: u64, now: u64) -> Option<String> {
    let fresh = plan_reading_fresh(status_at as f64, now as f64);
    plan_readout(info.wk, info.s5).filter(|_| fresh)
}

/// A queued prompt in the menu: its first line, cut with an ellipsis.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > QUEUE_ITEM_CHARS {
        let kept: String = line.chars().take(QUEUE_ITEM_CHARS - 3).collect();
        format!("{kept}\u{2026}")
    } else {
        line.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{PulseInfo, first_line, fresh_plan};
    use trunkr_pulse::usage::plan::PLAN_FRESH_MS;

    /// #419: the readout ages with the status it came on.
    #[test]
    fn a_plan_readout_goes_stale_with_its_status() {
        let info = PulseInfo { wk: Some(40), s5: Some(98), ..PulseInfo::default() };
        let (at, fresh) = (1_790_000_000_000, PLAN_FRESH_MS as u64);
        assert_eq!(
            fresh_plan(&info, at, at + fresh - 1).as_deref(),
            Some("week 40% \u{b7} 5 h 98%")
        );
        assert!(fresh_plan(&info, at, at + fresh).is_none(), "hours later it says nothing");
        assert!(fresh_plan(&info, 0, at).is_none());
    }

    /// #286: a switch the pane's screen makes unsafe types nothing, says so and keeps the model;
    /// a draft is stashed and the menu shows the pick at once.
    #[gpui::test]
    fn a_refused_model_switch_says_so_and_keeps_the_model(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        // Even a terminal that runs nothing has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            view.update(cx, |ws, cx| {
                let launch = trunkr_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
            });
        });
        let switch = |screen: String, alias, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let shown = format!("\x1b[2J\x1b[H{screen}");
                    ws.panes[&1].view.read(cx).feed_output(shown.as_bytes());
                    ws.switch_model(1, alias, window, cx);
                    (ws.panes[&1].agent.model.clone(), ws.overlay.read(cx).flash_showing())
                })
            })
        };
        let rule = "─".repeat(30);
        let composer = |note: &str| format!("\r\n{note:>30}\r\n{rule}\r\n❯ my draft\r\n{rule}");
        assert_eq!(switch(composer(""), "opus", cx), (Some("Opus".into()), false));
        let held = composer("› stashed");
        assert_eq!(switch(held, "haiku", cx), (Some("Opus".into()), true), "typed beside a stash");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    /// WHEN a prompt is queued for an agent at rest THEN it is sent at once; for one at work it waits,
    /// and the pane says so.
    #[gpui::test]
    fn a_prompt_for_an_agent_at_rest_does_not_wait(cx: &mut gpui::TestAppContext) {
        use super::super::send::tests::{CLAUDE, reports, setup};
        use trunkr_pulse::{Agent, Key, Status};
        let (view, cx) = setup(cx);
        let home = tempfile::TempDir::new().unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.launcher.set_queues(home.path().to_path_buf(), "key"))
        });
        // What its program got, and what waits.
        let mut next = |status, key, text: &str| {
            cx.update(|window, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| {
                    pane.feed_output(CLAUDE.as_bytes());
                    pane.set_status(reports(Agent::Claude, status, key), cx);
                    pane.take_sent();
                });
                view.update(cx, |ws, cx| ws.follow_up(1, text.into(), window, cx));
            });
            for _ in 0..3 {
                cx.run_until_parked();
                cx.executor().advance_clock(std::time::Duration::from_secs(1));
            }
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.panes[&1].view.read(cx).take_sent(), ws.queued_said(1))
            })
        };
        assert_eq!(
            next(Status::Idle, Key::Ready, "run the tests"),
            ("run the tests\r".into(), None)
        );
        let waits = Some((1, "write the notes".to_owned()));
        assert_eq!(next(Status::Working, Key::Tool, "write the notes"), (String::new(), waits));
    }

    #[test]
    fn a_queued_prompt_shows_its_first_line_cut_to_the_menu() {
        assert_eq!(first_line("run the tests\nthen fix them"), "run the tests");
        assert_eq!(first_line(&"x".repeat(60)), "x".repeat(60));
        assert_eq!(first_line(&"é".repeat(61)), format!("{}\u{2026}", "é".repeat(57)));
        assert_eq!(first_line(""), "");
    }

    /// The session snapshot records the Claude session a local pane runs, for a resume at the next
    /// start; once the quit is decided no status changes it, so the last write before the shells
    /// end keeps it.
    #[gpui::test]
    fn the_snapshot_records_a_panes_session_until_the_quit(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let report = |sid: &str, cx: &mut gpui::VisualTestContext| {
            let info = PulseInfo {
                status: trunkr_pulse::Status::Done,
                sid: Some(sid.into()),
                ..PulseInfo::default()
            };
            // Taken in within the update. Nothing runs the tasks: the idle terminal never started,
            // and its end, which ends the session too, may come at once (Linux).
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
        };
        let recorded = |sid: &str, cx: &mut gpui::VisualTestContext| {
            let snap = cx.update(|_, cx| view.read(cx).session_state().0);
            snap.to_string().contains(&format!("\"agentSession\":\"{sid}\""))
        };
        // A pane the start resumed remembers that session before any status.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let claude = trunkr_pulse::Agent::Claude;
                let resumed = super::Thread::new(claude, "resumed-session");
                let shell = crate::pane::Shell::idle().resumed(resumed);
                let launch = trunkr_core::shell::PaneLaunch::default();
                ws.new_pane(1, shell, launch, window, cx);
            })
        });
        assert!(recorded("resumed-session", cx), "the resumed session was not remembered");
        report("first-session", cx);
        assert!(recorded("first-session", cx), "the snapshot did not record the session");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.quit.under_way = true));
        report("second-session", cx);
        assert!(recorded("first-session", cx), "a status after the quit changed it");
    }
}
