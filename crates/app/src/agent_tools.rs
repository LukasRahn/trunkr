//! The agent tools' app side (#401, flag `AGENT_TOOLS`): the Claude Code plugin in the data
//! folder, the listener every pane's server calls, and what a call becomes: a request the main
//! window answers (`workspace/agent_asks.rs`) with a card the user clicks. A call that needs the
//! window's word waits for it: a pane's name, set at once, and a file, checked before its card. The
//! rules are `trunkr_core::agent_tools`'; the pipe and the server are `trunkr_askpass::tools`'.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use sha2::{Digest, Sha256};
use trunkr_account::mcp_sign_in::store::SignIns;
use trunkr_askpass::service::{app_helper, installed_helper};
use trunkr_askpass::tools::{Handler, ToolServer};
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::home_dir;
use trunkr_core::agent_tools::{
    ADD_FORWARD, ADD_SSH, CLOSE_PANE, CLOSE_TAB, CREATE_PROJECT, CREATE_WORKSPACE, CREATE_WORKTREE,
    ForwardAsk, GET_CONTEXT, HAND_OFF, HandOff, InCodex, LIST_PROJECTS, LIST_SSH_PROFILES,
    NAME_PANE, OPEN_FILE, OPEN_FOLDER, OPEN_URL, OPEN_WORKSPACE, Outcome, PAGE_PICTURE, PLUGIN_DIR,
    PageAsk, PaneAsk, ProjectAsk, READ_OUTPUT, READ_PAGE, RUN_IN_PANE, SEND_TO_PANE, SHOW_PAGE,
    SSH_RUN, START_FORWARD, STILL_ASKING, STOP_FORWARD, SWITCH_FOLDER, SshProfileAsk, TEST_SSH,
    TOOLS_ON, UNREACHABLE, WAIT_FOR_PANE, WorktreeAsk, add_forward_args, add_ssh_args,
    close_pane_arg, close_tab_arg, codex_config_state, codex_config_without, create_project_args,
    create_workspace_args, create_worktree_args, forward_name_arg, hand_off_args, is_tool,
    open_file_args, open_folder_path, open_url_arg, page_pane_arg, pane_name_arg, plugin_files,
    read_output_lines, replace_arg, run_in_pane_args, run_on_server_args, send_to_pane_args,
    show_page_args, ssh_run_args, ssh_test_args, wait_for_pane_args, with_earlier,
    workspace_name_arg,
};
use trunkr_core::flags::Flags;
use trunkr_core::layout::PaneId;
use trunkr_core::mcp_library::{self, FAILED, SPAWN, Server, Spawn};
use trunkr_core::mcp_probe::{Verdict, one_line};
use zeroize::Zeroizing;

use crate::helpers::{Program, missing};
use crate::mcp_sign_in;

/// Opens a secret the config holds sealed: a library server's key (#629).
pub type Open = Arc<dyn Fn(&str) -> Option<Zeroizing<String>> + Send + Sync>;

/// The MCP library as the listener's thread reads it (#629): the servers installed here, as the
/// settings have them now, and the project each pane is in, by all its entries' ids (none: a pane
/// outside every project). What a pane may start is read off both when it asks, so a server that
/// was taken from a project starts no more in its open panes.
#[derive(Clone)]
struct Library {
    servers: Arc<Mutex<Vec<Server>>>,
    projects: Arc<Mutex<HashMap<PaneId, Vec<String>>>>,
    /// How the servers' starts in the panes go, for their rows in the Library.
    starts: (Sender<ServerStart>, Receiver<ServerStart>),
    /// The sign-ins to the servers at an address, shared with the Library.
    sign_ins: Option<Arc<SignIns>>,
    /// The data folder, where the servers have their folders.
    data: PathBuf,
}

/// A pane's agent starts a server of the library: its id, and why it did not start, once the
/// helper says so, or that the user has to sign in first.
pub type ServerStart = (String, Option<Verdict>);

impl Default for Library {
    fn default() -> Library {
        // With nobody listening the oldest are kept: the rows' news, not their record.
        let starts = async_channel::bounded(256);
        let (servers, projects) = (Arc::default(), Arc::default());
        Library { servers, projects, starts, sign_ins: None, data: PathBuf::new() }
    }
}

impl Library {
    fn lock(&self) -> MutexGuard<'_, Vec<Server>> {
        self.servers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn projects(&self) -> MutexGuard<'_, HashMap<PaneId, Vec<String>>> {
        self.projects.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Claude Code's id in a [`trunkr_core::library_scope::Scope`].
const CLAUDE: &str = "claude";

/// The panes whose question the user has not answered yet, and each pane's call that stopped
/// waiting for its card (#639).
#[derive(Clone, Default)]
struct Asking {
    panes: Arc<Mutex<HashSet<PaneId>>>,
    unheard: Arc<Mutex<Unheards>>,
}

impl Asking {
    fn lock(&self) -> MutexGuard<'_, HashSet<PaneId>> {
        self.panes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn unheard(&self) -> MutexGuard<'_, Unheards> {
        self.unheard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What pane `pane`'s call that stopped waiting left for this `call`: the click's answer once
    /// it came (this call's own when it repeats that one), or the wait itself when `call` repeats
    /// it while its card is still up. Either is taken; a card dropped unanswered leaves nothing.
    fn take_unheard(&self, pane: PaneId, call: &str) -> Left {
        let mut unheard = self.unheard();
        let Some(waiting) = unheard.waiting.get(&pane) else { return Left::Nothing };
        let same = waiting.call == call;
        match waiting.answer.try_recv() {
            Ok(answer) => {
                unheard.waiting.remove(&pane);
                if same { Left::Own(answer) } else { Left::Answer(answer) }
            }
            Err(mpsc::TryRecvError::Empty) if same => {
                unheard.waiting.remove(&pane).map_or(Left::Nothing, Left::Same)
            }
            Err(mpsc::TryRecvError::Empty) => Left::Nothing,
            Err(mpsc::TryRecvError::Disconnected) => {
                unheard.waiting.remove(&pane);
                Left::Nothing
            }
        }
    }
}

/// The calls that stopped waiting for their card, one per pane (#639), and which session of the
/// pane each pane is in: a call that began in an earlier one leaves nothing for the next.
#[derive(Default)]
struct Unheards {
    waiting: HashMap<PaneId, Unheard>,
    sessions: HashMap<PaneId, u64>,
}

impl Unheards {
    fn session(&self, pane: PaneId) -> u64 {
        self.sessions.get(&pane).copied().unwrap_or_default()
    }

    /// Pane `pane` starts again or goes: what its old session's card answers is no call's.
    fn new_session(&mut self, pane: PaneId) {
        *self.sessions.entry(pane).or_default() += 1;
        self.waiting.remove(&pane);
    }

    /// `waiting`, for the pane's next call, unless the pane's session that made it is over.
    fn keep(&mut self, pane: PaneId, session: u64, waiting: Unheard) {
        if self.session(pane) == session {
            self.waiting.insert(pane, waiting);
        }
    }
}

/// A call that stopped waiting for its card's click (#639): which call it was (its tool and
/// arguments), and where the click's answer arrives.
struct Unheard {
    call: String,
    answer: mpsc::Receiver<Outcome>,
}

/// What a pane's earlier call left for its next one.
enum Left {
    Nothing,
    /// The user answered its card since: this call says so, once.
    Answer(Outcome),
    /// The same, and this call repeats it: the answer is this call's own, and no second card.
    Own(Outcome),
    /// This call repeats it and its card is still up: it waits for that card.
    Same(Unheard),
}

/// The window's outcome for a call that waits for it.
#[derive(Clone)]
pub struct Reply {
    to: SyncSender<Outcome>,
    /// The agent that calls, by its process (`trunkr_askpass::peer::starter`), where it is known.
    pub asker: Option<(u32, u64)>,
}

impl Reply {
    pub fn try_send(&self, outcome: Outcome) -> Result<(), TrySendError<Outcome>> {
        self.to.try_send(outcome)
    }
}

/// Of nobody in particular.
#[cfg(test)]
impl From<SyncSender<Outcome>> for Reply {
    fn from(to: SyncSender<Outcome>) -> Reply {
        Reply { to, asker: None }
    }
}

/// What an agent asked for, on its way to the main window.
pub enum ToolRequest {
    /// Offer to open `path` in a new tab.
    OpenFolder { pane: PaneId, path: PathBuf, reply: Reply },
    /// Offer to move the saved workspace of `pane`'s tab to `path` (#554).
    SwitchFolder { pane: PaneId, path: PathBuf, reply: Reply },
    /// Where `pane`'s agent is, of its own tab, at once (#554).
    GetContext { pane: PaneId, reply: Reply },
    /// Offer to run `command` in `cwd`, in a new pane beside `pane`.
    RunInPane { pane: PaneId, command: String, cwd: PathBuf, reply: Reply },
    /// Offer to start the pane named `target`, which `pane` started, again in its place with
    /// `command` in `cwd` (#639).
    ReplacePane { pane: PaneId, target: String, command: String, cwd: PathBuf, reply: Reply },
    /// Offer to run `command` in a new SSH pane beside `pane`, on the SSH profile named
    /// `profile`, once it is found (#556).
    RunOnServer { pane: PaneId, command: String, profile: String, reply: Reply },
    /// Offer to open `url` in a browser pane beside `pane`.
    OpenUrl { pane: PaneId, url: String, reply: Reply },
    /// Show the page the agent wrote beside `pane`, once it is stored: where it is open at once,
    /// else on a card.
    ShowPage { pane: PaneId, ask: PageAsk, reply: Reply },
    /// What the page in the browser pane named `target`, or in the one `pane` means without a
    /// name, says, or its `picture`: once the user agreed, but for a page that is the agent's.
    SeePage { pane: PaneId, target: Option<String>, picture: bool, reply: Reply },
    /// Name pane `pane` `name`, at once.
    NamePane { pane: PaneId, name: String, reply: Reply },
    /// Offer to show `path` in the Files panel at `line`, once it is found in the workspace folder.
    OpenFile { pane: PaneId, path: PathBuf, line: Option<u32>, reply: Reply },
    /// The last `lines` of each pane `pane` started, at once.
    ReadOutput { pane: PaneId, lines: usize, reply: Reply },
    /// Offer to switch on the port forward named `name`, once it is found; the call stops waiting
    /// at `until`, so the answer says what the forward is by then (#639).
    PortForward { pane: PaneId, name: String, until: Instant, reply: Reply },
    /// Offer to switch off the port forward named `name`, once it is found (#667).
    StopForward { pane: PaneId, name: String, reply: Reply },
    /// Offer to add the port forward `ask` describes and, if it asks for that, to switch it on
    /// (#690); `until` as for [`ToolRequest::PortForward`].
    AddForward { pane: PaneId, ask: ForwardAsk, until: Instant, reply: Reply },
    /// Offer to start an agent that continues from its brief, once that is written: beside `pane`,
    /// or in another checkout. `until` as for [`ToolRequest::PortForward`], for a new worktree.
    HandOff { pane: PaneId, ask: HandOff, until: Instant, reply: Reply },
    /// Offer to create workspace `name` on `folder` with `panes`, once their profiles are found.
    CreateWorkspace {
        pane: PaneId,
        name: String,
        folder: PathBuf,
        panes: Vec<PaneAsk>,
        reply: Reply,
    },
    /// Offer to make the project `ask` describes; the call stops waiting for what comes of it at
    /// `until`.
    CreateProject { pane: PaneId, ask: ProjectAsk, until: Instant, reply: Reply },
    /// Offer to create the worktree `ask` describes, once git was asked; `until` as above.
    CreateWorktree { pane: PaneId, ask: WorktreeAsk, until: Instant, reply: Reply },
    /// The user's projects, at once.
    ListProjects { pane: PaneId, reply: Reply },
    /// Offer to open the saved workspace named `name`, once it is found (#616).
    OpenWorkspace { pane: PaneId, name: String, reply: Reply },
    /// Offer to close the pane named `name` in `pane`'s tab, once it is found (#627).
    ClosePane { pane: PaneId, name: String, reply: Reply },
    /// Offer to close the open tab named `name`, or `pane`'s own (`None`), once it is found
    /// (#627).
    CloseTab { pane: PaneId, name: Option<String>, reply: Reply },
    /// The user's SSH profiles, at once (#402).
    ListSshProfiles { pane: PaneId, reply: Reply },
    /// Run `command` on the SSH profile named `profile`, asking first unless the user allowed it
    /// for this pane; the call stops waiting at `until`, so the run gets what is left.
    SshRun { pane: PaneId, profile: String, command: String, until: Instant, reply: Reply },
    /// Log in to the SSH profile named `profile` and out again (#706), asking first unless the
    /// user allowed `ssh_run` there for this pane. `until` goes along with `ssh_run`'s card path;
    /// a test runs its whole [`trunkr_core::agent_tools::SSH_TEST_SECS`] whenever it starts.
    SshTest { pane: PaneId, profile: String, until: Instant, reply: Reply },
    /// Offer to add the SSH profile `ask` describes (#706).
    AddSsh { pane: PaneId, ask: SshProfileAsk, reply: Reply },
    /// Type `text` into the agent of the pane named `target` and send it (#761): at once into a
    /// pane `pane` started, else once a card agreed; the call stops waiting at `until`.
    SendToPane { pane: PaneId, target: String, text: String, until: Instant, reply: Reply },
    /// Answer once the pane named `target`, which `pane` started, is done, needs the user or has
    /// ended, or at `until` (#761).
    WaitForPane { pane: PaneId, target: String, until: Instant, reply: Reply },
    /// Offer to switch the theme to the theme file `theme`, or with `""` back to the built-in
    /// theme (#815).
    SetTheme { pane: PaneId, theme: String, reply: Reply },
    /// Offer the agent a PNG of the window (#1025): on a card, as it shows all of it.
    WindowPicture { pane: PaneId, reply: Reply },
    /// What the About server tells `pane`'s agent at its start (#1091), at once: no tool, the
    /// server's question.
    AboutStart { pane: PaneId, reply: Reply },
    /// Rewrite the About of `pane`'s tab's saved workspace with `text`, read as `version`: at
    /// once, or on a card when it drops most of the old one (#1091).
    UpdateAbout { pane: PaneId, text: String, version: String, reply: Reply },
}

impl ToolRequest {
    pub fn pane(&self) -> PaneId {
        match self {
            ToolRequest::OpenFolder { pane, .. }
            | ToolRequest::SwitchFolder { pane, .. }
            | ToolRequest::GetContext { pane, .. }
            | ToolRequest::RunInPane { pane, .. }
            | ToolRequest::ReplacePane { pane, .. }
            | ToolRequest::RunOnServer { pane, .. }
            | ToolRequest::OpenUrl { pane, .. }
            | ToolRequest::ShowPage { pane, .. }
            | ToolRequest::SeePage { pane, .. }
            | ToolRequest::NamePane { pane, .. }
            | ToolRequest::OpenFile { pane, .. }
            | ToolRequest::ReadOutput { pane, .. }
            | ToolRequest::PortForward { pane, .. }
            | ToolRequest::StopForward { pane, .. }
            | ToolRequest::AddForward { pane, .. }
            | ToolRequest::HandOff { pane, .. }
            | ToolRequest::CreateWorkspace { pane, .. }
            | ToolRequest::CreateProject { pane, .. }
            | ToolRequest::CreateWorktree { pane, .. }
            | ToolRequest::ListProjects { pane, .. }
            | ToolRequest::OpenWorkspace { pane, .. }
            | ToolRequest::ClosePane { pane, .. }
            | ToolRequest::CloseTab { pane, .. }
            | ToolRequest::ListSshProfiles { pane, .. }
            | ToolRequest::SshRun { pane, .. }
            | ToolRequest::SshTest { pane, .. }
            | ToolRequest::AddSsh { pane, .. }
            | ToolRequest::SendToPane { pane, .. }
            | ToolRequest::WaitForPane { pane, .. }
            | ToolRequest::SetTheme { pane, .. }
            | ToolRequest::WindowPicture { pane, .. }
            | ToolRequest::AboutStart { pane, .. }
            | ToolRequest::UpdateAbout { pane, .. } => *pane,
        }
    }

    /// Where what came of it goes: the call waits there.
    #[cfg(test)]
    pub fn reply(&self) -> &Reply {
        match self {
            ToolRequest::OpenFolder { reply, .. }
            | ToolRequest::SwitchFolder { reply, .. }
            | ToolRequest::GetContext { reply, .. }
            | ToolRequest::RunInPane { reply, .. }
            | ToolRequest::ReplacePane { reply, .. }
            | ToolRequest::RunOnServer { reply, .. }
            | ToolRequest::OpenUrl { reply, .. }
            | ToolRequest::ShowPage { reply, .. }
            | ToolRequest::SeePage { reply, .. }
            | ToolRequest::NamePane { reply, .. }
            | ToolRequest::OpenFile { reply, .. }
            | ToolRequest::ReadOutput { reply, .. }
            | ToolRequest::PortForward { reply, .. }
            | ToolRequest::StopForward { reply, .. }
            | ToolRequest::AddForward { reply, .. }
            | ToolRequest::HandOff { reply, .. }
            | ToolRequest::CreateWorkspace { reply, .. }
            | ToolRequest::CreateProject { reply, .. }
            | ToolRequest::CreateWorktree { reply, .. }
            | ToolRequest::ListProjects { reply, .. }
            | ToolRequest::OpenWorkspace { reply, .. }
            | ToolRequest::ClosePane { reply, .. }
            | ToolRequest::CloseTab { reply, .. }
            | ToolRequest::ListSshProfiles { reply, .. }
            | ToolRequest::SshRun { reply, .. }
            | ToolRequest::SshTest { reply, .. }
            | ToolRequest::AddSsh { reply, .. }
            | ToolRequest::SendToPane { reply, .. }
            | ToolRequest::WaitForPane { reply, .. }
            | ToolRequest::SetTheme { reply, .. }
            | ToolRequest::WindowPicture { reply, .. }
            | ToolRequest::AboutStart { reply, .. }
            | ToolRequest::UpdateAbout { reply, .. } => reply,
        }
    }
}

/// How long a call waits for the window to do what needs no card: it is busy only when it hangs.
const DONE_WAIT: Duration = Duration::from_secs(10);
/// How long a call with a card waits for the user's click (#471): under the minute many agents
/// give a tool call, and the helper's own wait.
const ANSWER_WAIT: Duration = Duration::from_secs(50);
/// What an `ssh_run` or `start_port_forward` leaves of its call's wait (#402, #639): the pipes'
/// grace after ssh ended, and time for the answer to be heard.
const RUN_MARGIN: Duration = Duration::from_secs(3);
/// What an agent hears when the user has not clicked in time.
pub const NO_ANSWER_YET: &str = "No answer yet: the question is still up in Trunkr. If the user \
    agrees later, it happens then. The same call again waits for their answer; any other call of \
    Trunkr's tools from here says it once they answered.";
/// The same for `ssh_run` (#402): a later Allow lets the agent run commands there, but runs none.
pub const SSH_NO_ANSWER: &str = "No answer yet: the question is still up in Trunkr. The same \
    ssh_run again waits for their answer; once they allowed it, call ssh_run again to run it.";
/// What a call hears while the user has the agent tools switched off (#472).
pub const SWITCHED_OFF: &str = "The user has switched Trunkr's agent tools off.";

/// The tools for the panes of one app: started at the first pane that gets them.
pub struct AgentTools {
    plugin: PathBuf,
    sock_dir: PathBuf,
    tx: Sender<ToolRequest>,
    rx: Option<Receiver<ToolRequest>>,
    asking: Asking,
    server: OnceCell<Option<ToolServer>>,
    /// The user's switch in Settings (#472): off, every call is refused.
    on: Arc<AtomicBool>,
    /// The MCP library's servers (#629, flag `MCP_LIBRARY`), and what opens their keys.
    library: Library,
    open: Open,
    /// The plugin folders given to panes so far: each project, and the folder of its panes.
    sets: Mutex<Vec<(Vec<String>, PathBuf)>>,
    /// The listener's name, the same for each run on the data folder (#765,
    /// `net::listen_named`): a shell that ran on in its holder calls the next run there. `None`:
    /// a fresh address per run.
    name: Option<String>,
}

impl AgentTools {
    /// `plugin`: the folder the projects' plugin folders go beside (absolute: Claude Code skips a
    /// relative one); `sock_dir`: where the listener's socket goes off Windows.
    /// `open`: what opens a library server's stored key.
    pub fn new(plugin: PathBuf, sock_dir: PathBuf, open: Open) -> AgentTools {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let on = Arc::new(AtomicBool::new(true));
        let data = plugin.parent().map(Path::to_owned).unwrap_or_default();
        let (server, library) = (OnceCell::new(), Library { data, ..Library::default() });
        let sets = Mutex::default();
        let name = None;
        AgentTools {
            plugin,
            sock_dir,
            tx,
            rx: Some(rx),
            asking,
            server,
            on,
            library,
            open,
            sets,
            name,
        }
    }

    /// The listener is to be at `name` (#765), in `folder` where one is given (#1164: its socket's
    /// path is too long in its own): set before the first pane gets its tools.
    pub fn listen_at(&mut self, name: String, folder: Option<PathBuf>) {
        self.name = Some(name);
        if let Some(folder) = folder {
            self.sock_dir = folder;
        }
    }

    /// Where the servers' sign-ins are kept: set before the first pane gets its tools.
    pub fn sign_in_with(&mut self, sign_ins: Arc<SignIns>) {
        self.library.sign_ins = Some(sign_ins);
        let servers = self.library.lock().clone();
        self.set_library(servers);
    }

    /// Where its listener's socket goes off Windows.
    pub fn sock_dir(&self) -> &Path {
        &self.sock_dir
    }

    /// Pane `id`'s shell ran on through a restart in its holder (#765): the token its agents hold,
    /// for `address`, answers again, for the process it was bound to (`root`), as a pane of
    /// `project`. `false` when it cannot (another address this run, that process gone).
    pub fn restore(
        &self,
        id: PaneId,
        project: &[String],
        address: &str,
        token: &str,
        root: (u32, u64),
    ) -> bool {
        let Some(server) = self.server.get_or_init(|| self.start()).as_ref() else {
            return false;
        };
        // The project first, as `pane_env` sets it: the token never answers without it.
        self.library.projects().insert(id, project.to_vec());
        if !server.restore(id, address, token, root) {
            self.library.projects().remove(&id);
            return false;
        }
        self.asking.unheard().new_session(id);
        // Its project's plugin folder, which the pane names and this run's start swept.
        let _ = self.plugin_for(project);
        true
    }

    /// The user answered pane `id`'s question (or it went unasked): its agent may ask again.
    pub fn answered(&self, id: PaneId) {
        self.asking.lock().remove(&id);
    }

    /// The user's switch (#472): off, the panes started from now get no tools and every call is
    /// refused.
    pub fn set_on(&self, on: bool) {
        let was = self.on.swap(on, Ordering::Relaxed);
        // The plugin names Trunkr's own server only while it is on (#629).
        if was != on {
            self.write_plugins();
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// The MCP library's servers as the settings have them now (#629): the agents started from
    /// here on get these, and a helper asking for another one starts nothing. The plugins of the
    /// open panes follow.
    pub fn set_library(&self, mut servers: Vec<Server>) {
        mcp_sign_in::mark(self.library.sign_ins.as_deref(), &mut servers);
        let changed = {
            let mut library = self.library.lock();
            let changed = *library != servers;
            *library = servers;
            changed
        };
        if changed {
            self.write_plugins();
        }
    }

    /// The library's servers `agent` gets in a pane of `project`.
    pub fn library_for(&self, project: &[String], agent: &str) -> Vec<Server> {
        let library = self.library.lock();
        let gets = |s: &&Server| s.scope.in_project(project) && s.scope.for_agent(agent);
        library.iter().filter(gets).cloned().collect()
    }

    /// Whether a pane of `project` starting now gets anything: Trunkr's own tools, or a server of
    /// the library, whichever agent has it.
    pub fn serves_for(&self, project: &[String]) -> bool {
        self.is_on() || self.library.lock().iter().any(|s| s.on && s.scope.in_project(project))
    }

    /// The plugin's `.mcp.json` with `servers`.
    fn mcp_json(&self, servers: &[Server]) -> String {
        // Without the library the file is what it always was, the switch on or off.
        let own = self.is_on() || !Flags::this_build().mcp_library;
        mcp_library::mcp_json(own, servers)
    }

    fn sets(&self) -> MutexGuard<'_, Vec<(Vec<String>, PathBuf)>> {
        self.sets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the projects' plugin folders are. Each is named as the plugin is, so a Trunkr started
    /// from a pane drops it (`trunkr_core::agent_tools::plugin_dirs`).
    fn sets_root(&self) -> PathBuf {
        self.plugin.with_file_name(format!("{PLUGIN_DIR}-sets"))
    }

    /// The plugin folder for a pane of `project`, made at its first pane: it names what the project
    /// gets and nothing else, as Claude Code connects to a server at an address without asking the
    /// app. It goes by the project and not by the servers: it follows the library, so a Claude Code
    /// started in an open pane has what is in there now. `None`: it could not be written, and the
    /// pane gets no plugin.
    pub fn plugin_for(&self, project: &[String]) -> Option<PathBuf> {
        let known = |(of, dir): &(Vec<String>, PathBuf)| (of == project).then(|| dir.clone());
        if let Some(dir) = self.sets().iter().find_map(known) {
            return Some(dir);
        }
        let mcp_json = self.mcp_json(&self.library_for(project, CLAUDE));
        // Named by the project's id: a pane that ran on through a restart (#765) still names its
        // own, with another tab saved in the project since.
        let lead = project.first().map_or("", String::as_str);
        let hash = Sha256::digest(lead.as_bytes());
        let name: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        let dir = self.sets_root().join(name).join(PLUGIN_DIR);
        install_plugin(&dir, &mcp_json)
            .inspect_err(|e| log::warn!("agent tools: the plugin was not put in place: {e}"))
            .ok()?;
        let mut sets = self.sets();
        sets.retain(|(_, d)| *d != dir);
        sets.push((project.to_vec(), dir.clone()));
        Some(dir)
    }

    /// The projects' plugins as the switch and the library are now.
    fn write_plugins(&self) {
        let known: Vec<(Vec<String>, PathBuf)> = self.sets().clone();
        for (project, dir) in known {
            let mcp_json = self.mcp_json(&self.library_for(&project, CLAUDE));
            if let Err(e) = install_plugin(&dir, &mcp_json) {
                log::warn!("agent tools: a project's plugin was not written: {e}");
            }
        }
    }

    /// The requests, for the main window to answer; once.
    pub fn take_requests(&mut self) -> Option<Receiver<ToolRequest>> {
        self.rx.take()
    }

    /// How the library's servers start in the panes from now on.
    pub fn server_starts(&self) -> Receiver<ServerStart> {
        self.library.starts.1.clone()
    }

    /// Pane `id`'s variables with a fresh token; `None`: this pane gets no tools (no helper beside
    /// the app, a plugin folder that cannot be written, no listener). A new session: what the old
    /// one's card answers is not its to hear (#639).
    /// `project`: the project it is in, whose servers are the only ones its helper is told how to
    /// start.
    pub fn pane_env(&self, id: PaneId, project: &[String]) -> Option<[(&'static str, String); 3]> {
        self.asking.unheard().new_session(id);
        self.library.projects().insert(id, project.to_vec());
        self.server.get_or_init(|| self.start()).as_ref()?.pane_env(id)
    }

    /// Pane `id` is gone: its token answers nothing any more.
    /// Its question stays open: only the answer frees it, so a restarted pane with the same id
    /// cannot put up a second dialog beside the first. That answer reaches no call (#639).
    pub fn drop_pane(&self, id: PaneId) {
        self.asking.unheard().new_session(id);
        self.library.projects().remove(&id);
        if let Some(Some(server)) = self.server.get() {
            server.drop_pane(id);
        }
    }

    /// Pane `id`'s process (its shell, or its agent) is `pid`: only it and what it starts may
    /// call as the pane (#503).
    pub fn bind(&self, id: PaneId, pid: u32) {
        if let Some(Some(server)) = self.server.get() {
            server.bind(id, pid);
        }
    }

    fn start(&self) -> Option<ToolServer> {
        // Not the holders' copy of the helper, which may still be on its way: a kept pane's tools
        // come back here at the start (#844). Each new pane's variables ask for it.
        if app_helper().is_none() {
            // `cargo build -p trunkr` alone does not build it (it is trunkr_askpass's).
            log::warn!("no trunkr-askpass beside the app: the panes get no agent tools");
            return None;
        }
        // What an earlier run left of its projects' plugins: a pane that ran on gets its own back.
        let _ = fs::remove_dir_all(self.sets_root());
        // And the one folder for all projects of an earlier build, which named every server.
        let _ = fs::remove_dir_all(&self.plugin);
        let library = (self.library.clone(), self.open.clone());
        let handler =
            handler(self.tx.clone(), self.asking.clone(), self.on.clone(), library, ANSWER_WAIT);
        let name = self.name.as_deref();
        let server = ToolServer::start_at(&self.sock_dir, name, installed_helper, handler);
        if server.is_none() {
            log::warn!("agent tools: no listener, the panes get no tools");
        }
        // #765: the folder's own name was taken or too long: kept panes' tools stay quiet.
        if let (Some(name), Some(server)) = (&self.name, &server)
            && !server.address().contains(&name[..8])
        {
            log::warn!("agent tools: not at this folder's address; kept panes get none");
        }
        server
    }
}

#[cfg(test)]
impl AgentTools {
    /// The library's servers ([`AgentTools::set_library`]).
    pub fn library(&self) -> Vec<Server> {
        self.library.lock().clone()
    }

    /// [`AgentTools::serves_for`] a pane outside every project.
    pub fn serves(&self) -> bool {
        self.serves_for(&[])
    }

    /// As the listener marks a pane once its request is on its way to the window.
    pub fn mark_asking(&self, id: PaneId) {
        self.asking.lock().insert(id);
    }

    pub fn is_asking(&self, id: PaneId) -> bool {
        self.asking.lock().contains(&id)
    }
}

/// Codex's `config.toml`: in `CODEX_HOME` when the user set that, else in `~/.codex` (#445). An
/// account's folder gets it from there at each start.
pub fn codex_config_path() -> Option<PathBuf> {
    home_dir().map(|_| crate::agents::system_homes().codex.join("config.toml"))
}

/// How Trunkr's tools stand in Codex's config; no file counts as without them.
pub fn codex_tools() -> InCodex {
    let helper = app_helper();
    let helper = helper.as_deref().and_then(Path::to_str).unwrap_or_default();
    codex_text().map_or(InCodex::Missing, |text| codex_config_state(&text, helper))
}

fn codex_text() -> Option<String> {
    codex_config_path().and_then(|path| fs::read_to_string(path).ok())
}

/// Whether Claude Code's rules in `dir` (a Claude folder, or a project's `.claude`) allow or deny
/// Trunkr's tools by the plugin's former name. Only ever read.
pub fn claude_has_former_rules(dir: &Path) -> bool {
    ["settings.json", "settings.local.json"].iter().any(|name| {
        let file = dir.join(name);
        // Never a pipe: a look at one waits for whoever writes it.
        let text = file.is_file().then(|| fs::read_to_string(&file).ok()).flatten();
        let settings = text.and_then(|text| serde_json::from_str(&text).ok());
        settings.is_some_and(|settings| trunkr_core::agent_tools::rules_for_former_tools(&settings))
    })
}

/// What a click wrote into Codex's config.
pub struct CodexWritten {
    /// Whether the file changed; `false`: it was as it should be.
    pub changed: bool,
    /// The file, as the user knows its path.
    pub file: PathBuf,
}

/// Trunkr's server added to Codex's config (#445), the user's own text kept. Only on the user's
/// click: the file is Codex's. The Library's servers in it are `crate::agent_files`'.
pub fn add_tools_to_codex() -> Result<CodexWritten, String> {
    let helper = app_helper().ok_or_else(|| missing(Program::Tools.file()))?;
    let helper = helper.to_str().ok_or("The helper's path is not plain text.")?;
    let file = codex_config_path().ok_or("No home folder to find Codex's config in.")?;
    Ok(CodexWritten { changed: write_codex(&file, helper)?, file })
}

/// Trunkr's server taken out of Codex's config again, on the user's click.
pub fn remove_tools_from_codex() -> Result<bool, String> {
    let file = codex_config_path().ok_or("No home folder to find Codex's config in.")?;
    crate::agent_files::rewrite(&file, "Codex's config.toml", codex_config_without)
}

/// [`add_tools_to_codex`] for the config at `path`, with `helper` as the server's program; whether
/// that changed it.
fn write_codex(path: &Path, helper: &str) -> Result<bool, String> {
    let change = |now: &str| trunkr_core::agent_tools::codex_config(now, helper);
    crate::agent_files::rewrite(path, "Codex's config.toml", change)
}

/// The plugin's files in `dir`, each written only when it differs: its manifest, and `mcp_json`
/// as its servers (Trunkr's own, and the library's, #629).
fn install_plugin(dir: &Path, mcp_json: &str) -> io::Result<()> {
    let [(manifest, plugin_json), (servers, _)] = plugin_files();
    for (name, content) in [(manifest, plugin_json.as_str()), (servers, mcp_json)] {
        let file = dir.join(name);
        if fs::read(&file).is_ok_and(|b| b == content.as_bytes()) {
            continue;
        }
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&file, content.as_bytes())?;
    }
    Ok(())
}

/// What a call does: [`window_handler`], after what the pane's call that stopped waiting for its
/// card left (#639). Its answer, once the user clicked, goes before this call's, once; the same
/// call again, while that card is up, waits for it instead of being refused.
fn handler(
    tx: Sender<ToolRequest>,
    asking: Asking,
    on: Arc<AtomicBool>,
    (library, open): (Library, Open),
    answer: Duration,
) -> Handler {
    let window = window_handler(tx, asking.clone(), answer);
    Box::new(move |pane, tool, args, peer| {
        // A helper asking what a library server runs (#629): no tool, so the tools' switch does
        // not decide it. Answered here, off the UI thread: the key is opened for this one answer.
        if tool == SPAWN {
            if !Flags::this_build().mcp_library {
                return Outcome::error(format!("Unknown tool: {tool}"));
            }
            // Only what this pane's project gets: another server is not its to start.
            let servers = library.lock().clone();
            let project = library.projects().get(&pane).cloned().unwrap_or_default();
            let open = |sealed: &str| open(sealed).map(|key| key.as_str().to_owned());
            let access = |server: &Server, refused: Option<&str>| {
                mcp_sign_in::access(library.sign_ins.as_deref(), server, refused)
            };
            let folders = |server: &Server| crate::mcp_library::folders(&library.data, server);
            let told = mcp_library::spawn_reply(&servers, &project, args, folders, open, access);
            let start = match mcp_library::parse_spawn(&told.text) {
                Some(Spawn::Program { .. } | Spawn::Http { .. }) => Some(None),
                Some(Spawn::SignIn(_)) => Some(Some(Verdict::SignIn)),
                _ if told.is_error => Some(Some(Verdict::Failed(one_line(&told.text)))),
                _ => None,
            };
            if let Some((id, start)) = args.get("id").and_then(|id| id.as_str()).zip(start) {
                let _ = library.starts.0.try_send((id.to_owned(), start));
            }
            return told;
        }
        // The same helper, whose server did not start.
        if tool == FAILED && Flags::this_build().mcp_library {
            let servers = library.lock().clone();
            let project = library.projects().get(&pane).cloned().unwrap_or_default();
            if let Some((id, why)) = mcp_library::failed_start(&servers, &project, args) {
                let _ = library.starts.0.try_send((id, Some(Verdict::Failed(why))));
            }
            return Outcome::ok("");
        }
        let on = on.load(Ordering::Relaxed);
        // Trunkr's own server asking at its start whether to offer the tools at all (#629).
        if tool == TOOLS_ON {
            return Outcome::ok(if on { "on" } else { "off" });
        }
        // Off, every call is refused (#472): a repeat of one whose card is up too.
        if !on {
            return Outcome::error(SWITCHED_OFF);
        }
        // The About server's question at its start (#1091) is no call of the agent's: an answer
        // a card left for the pane's next call is not its to take.
        if tool == trunkr_core::workspace_about::START {
            return window(pane, tool, args, peer);
        }
        let session = asking.unheard().session(pane);
        match asking.take_unheard(pane, &call_of(tool, args)) {
            Left::Nothing => window(pane, tool, args, peer),
            Left::Answer(earlier) => with_earlier(&earlier, window(pane, tool, args, peer)),
            Left::Own(outcome) => outcome,
            Left::Same(waiting) => match waiting.answer.recv_timeout(answer) {
                Ok(outcome) => outcome,
                Err(RecvTimeoutError::Timeout) => {
                    asking.unheard().keep(pane, session, waiting);
                    no_answer_yet(tool)
                }
                // Dropped unanswered: its pane went or started again.
                Err(RecvTimeoutError::Disconnected) => Outcome::error(UNREACHABLE),
            },
        }
    })
}

/// Which call it is: a repeat has the same tool and arguments, in any order.
fn call_of(tool: &str, args: &serde_json::Value) -> String {
    let sorted: std::collections::BTreeMap<_, _> = args.as_object().into_iter().flatten().collect();
    format!("{tool} {}", serde_json::json!(sorted))
}

/// What a call with a card hears when the user has not clicked in time.
fn no_answer_yet(tool: &str) -> Outcome {
    Outcome::ok(if tool == SSH_RUN { SSH_NO_ANSWER } else { NO_ANSWER_YET })
}

/// What a call does, on the listener's thread: the arguments are checked here, off the UI
/// thread, and the user is asked in the main window. The call waits for the window: at most
/// `answer` for a card's click (#471), [`DONE_WAIT`] for the rest.
fn window_handler(tx: Sender<ToolRequest>, asking: Asking, answer: Duration) -> Handler {
    Box::new(move |pane, tool, args, peer| {
        // What this call leaves for the next one is its session's alone.
        let session = asking.unheard().session(pane);
        let (to, outcome) = mpsc::sync_channel(1);
        let reply = Reply { to, asker: trunkr_askpass::peer::starter(peer) };
        // Every call waits for the window. A card (`asks`) takes the pane's one open question and
        // waits for the user's answer; the rest are done at once.
        let card = |request: Result<ToolRequest, String>| (request, true);
        let now = |request: Result<ToolRequest, String>| (request, false);
        let (request, asks) = match tool {
            // The About server's question at its start (#1091): no tool, answered at once.
            trunkr_core::workspace_about::START if Flags::this_build().workspace_about => {
                now(Ok(ToolRequest::AboutStart { pane, reply }))
            }
            // A tool this build does not offer, though the pipe can name any: `open_url` without
            // the browser pane.
            _ if !is_tool(tool) => return Outcome::error(format!("Unknown tool: {tool}")),
            // Saved at once, but one that drops most of the About waits for a card.
            trunkr_core::agent_tools::UPDATE_ABOUT => card(
                trunkr_core::agent_tools::about_args(args)
                    .map(|(text, version)| ToolRequest::UpdateAbout { pane, text, version, reply }),
            ),
            NAME_PANE => {
                now(pane_name_arg(args).map(|name| ToolRequest::NamePane { pane, name, reply }))
            }
            READ_OUTPUT => now(read_output_lines(args).map(|lines| ToolRequest::ReadOutput {
                pane,
                lines,
                reply,
            })),
            OPEN_FOLDER => {
                card(open_folder_path(args, Path::is_dir).map(|path| ToolRequest::OpenFolder {
                    pane,
                    path,
                    reply,
                }))
            }
            RUN_IN_PANE => card(match (run_on_server_args(args), replace_arg(args)) {
                (Some(_), Some(_)) => {
                    Err("`replace` is for a pane on this computer: leave out `ssh`.".into())
                }
                (Some(on), None) => on.map(|(command, profile)| ToolRequest::RunOnServer {
                    pane,
                    command,
                    profile,
                    reply,
                }),
                (None, Some(target)) => target.and_then(|target| {
                    run_in_pane_args(args, Path::is_dir).map(|(command, cwd)| {
                        ToolRequest::ReplacePane { pane, target, command, cwd, reply }
                    })
                }),
                (None, None) => run_in_pane_args(args, Path::is_dir)
                    .map(|(command, cwd)| ToolRequest::RunInPane { pane, command, cwd, reply }),
            }),
            OPEN_URL => {
                let url = open_url_arg(args, &crate::browser_pane::wide_folders());
                card(url.map(|url| ToolRequest::OpenUrl { pane, url, reply }))
            }
            SHOW_PAGE => {
                card(show_page_args(args).map(|ask| ToolRequest::ShowPage { pane, ask, reply }))
            }
            READ_PAGE | PAGE_PICTURE => {
                let picture = tool == PAGE_PICTURE;
                card(page_pane_arg(args).map(|target| ToolRequest::SeePage {
                    pane,
                    target,
                    picture,
                    reply,
                }))
            }
            OPEN_FILE => card(
                open_file_args(args, Path::is_file).map(|(path, line)| ToolRequest::OpenFile {
                    pane,
                    path,
                    line,
                    reply,
                }),
            ),
            START_FORWARD => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                card(forward_name_arg(args).map(|name| ToolRequest::PortForward {
                    pane,
                    name,
                    until,
                    reply,
                }))
            }
            STOP_FORWARD => card(forward_name_arg(args).map(|name| ToolRequest::StopForward {
                pane,
                name,
                reply,
            })),
            ADD_FORWARD => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                card(add_forward_args(args).map(|ask| ToolRequest::AddForward {
                    pane,
                    ask,
                    until,
                    reply,
                }))
            }
            HAND_OFF => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                let args = hand_off_args(args, Path::is_dir);
                card(args.map(|ask| ToolRequest::HandOff { pane, ask, until, reply }))
            }
            CREATE_WORKSPACE => {
                card(create_workspace_args(args, Path::is_dir).map(|(name, folder, panes)| {
                    ToolRequest::CreateWorkspace { pane, name, folder, panes, reply }
                }))
            }
            CREATE_PROJECT => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                let ask = create_project_args(args, Path::is_dir);
                card(ask.map(|ask| ToolRequest::CreateProject { pane, ask, until, reply }))
            }
            CREATE_WORKTREE => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                let ask = create_worktree_args(args);
                card(ask.map(|ask| ToolRequest::CreateWorktree { pane, ask, until, reply }))
            }
            LIST_PROJECTS => now(Ok(ToolRequest::ListProjects { pane, reply })),
            OPEN_WORKSPACE => {
                card(workspace_name_arg(args).map(|name| ToolRequest::OpenWorkspace {
                    pane,
                    name,
                    reply,
                }))
            }
            CLOSE_PANE => {
                card(close_pane_arg(args).map(|name| ToolRequest::ClosePane { pane, name, reply }))
            }
            CLOSE_TAB => {
                card(close_tab_arg(args).map(|name| ToolRequest::CloseTab { pane, name, reply }))
            }
            trunkr_core::agent_tools::SET_THEME => {
                let theme = trunkr_core::agent_tools::theme_arg(args);
                card(theme.map(|theme| ToolRequest::SetTheme { pane, theme, reply }))
            }
            trunkr_core::agent_tools::WINDOW_PICTURE => {
                card(Ok(ToolRequest::WindowPicture { pane, reply }))
            }
            LIST_SSH_PROFILES => now(Ok(ToolRequest::ListSshProfiles { pane, reply })),
            GET_CONTEXT => now(Ok(ToolRequest::GetContext { pane, reply })),
            SWITCH_FOLDER => {
                card(open_folder_path(args, Path::is_dir).map(|path| ToolRequest::SwitchFolder {
                    pane,
                    path,
                    reply,
                }))
            }
            // A card unless the user allowed it already: either way it waits as long as a card.
            SSH_RUN => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                card(ssh_run_args(args).map(|(profile, command)| ToolRequest::SshRun {
                    pane,
                    profile,
                    command,
                    until,
                    reply,
                }))
            }
            TEST_SSH => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                card(ssh_test_args(args).map(|profile| ToolRequest::SshTest {
                    pane,
                    profile,
                    until,
                    reply,
                }))
            }
            ADD_SSH => card(add_ssh_args(args).map(|ask| ToolRequest::AddSsh { pane, ask, reply })),
            // A card only for a pane it did not start, but either way as long as a card: a send
            // waits while the user types there, a wait for the helper.
            SEND_TO_PANE => {
                let until = Instant::now() + answer.saturating_sub(RUN_MARGIN);
                card(send_to_pane_args(args).map(|(target, text)| ToolRequest::SendToPane {
                    pane,
                    target,
                    text,
                    until,
                    reply,
                }))
            }
            WAIT_FOR_PANE => card(wait_for_pane_args(args).map(|(target, secs)| {
                let most = answer.saturating_sub(RUN_MARGIN);
                let until = Instant::now() + Duration::from_secs(secs).min(most);
                ToolRequest::WaitForPane { pane, target, until, reply }
            })),
            _ => return Outcome::error(format!("Unknown tool: {tool}")),
        };
        let request = match request {
            Ok(request) => request,
            Err(e) => return Outcome::error(e),
        };
        if asks && !asking.lock().insert(pane) {
            return Outcome::error(STILL_ASKING);
        }
        let wait = if asks { answer } else { DONE_WAIT };
        let heard = match tx.try_send(request) {
            Ok(()) => outcome.recv_timeout(wait),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        heard.unwrap_or_else(|e| match e {
            // The card stays up (or is still on its way): the slot with it, until the click, and
            // what the click says for the pane's next call (#639): the channel itself, so a click
            // just after the timeout is kept too.
            RecvTimeoutError::Timeout if asks => {
                let waiting = Unheard { call: call_of(tool, args), answer: outcome };
                asking.unheard().keep(pane, session, waiting);
                no_answer_yet(tool)
            }
            RecvTimeoutError::Timeout => Outcome::error("Trunkr did not answer in time."),
            // Dropped unanswered: no card came of it, the pane may ask again.
            RecvTimeoutError::Disconnected => {
                if asks {
                    asking.lock().remove(&pane);
                }
                Outcome::error(UNREACHABLE)
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use trunkr_core::names;

    #[test]
    fn the_plugin_goes_in_place_once_and_back_when_changed() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join(PLUGIN_DIR);
        let [_, (servers, mcp_json)] = plugin_files();
        install_plugin(&dir, &mcp_json).unwrap();
        for (name, content) in plugin_files() {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), content);
        }
        fs::write(dir.join(servers), "{}").unwrap();
        install_plugin(&dir, &mcp_json).unwrap();
        assert_eq!(fs::read_to_string(dir.join(servers)).unwrap(), mcp_json);
    }

    /// What opens a key sealed as `sealed:<key>`, as the keystore would.
    fn opener() -> Open {
        Arc::new(|sealed| {
            let key = sealed.strip_prefix("sealed:")?;
            Some(Zeroizing::new(format!("{}{key}", mcp_library::SEAL_TAG)))
        })
    }

    /// The tools' handler with an empty library.
    fn handler(
        tx: Sender<ToolRequest>,
        asking: Asking,
        on: Arc<AtomicBool>,
        answer: Duration,
    ) -> impl Fn(PaneId, &str, &serde_json::Value) -> Outcome {
        let handler = super::handler(tx, asking, on, (Library::default(), opener()), answer);
        move |pane, tool, args| handler(pane, tool, args, None)
    }

    fn library_server(id: &str, on: bool) -> Server {
        Server {
            id: id.into(),
            name: id.into(),
            run: mcp_library::Run::Program {
                command: "npx".into(),
                args: vec!["-y".into(), format!("{id}-mcp")],
                env: Vec::new(),
                secrets: vec![("API_KEY".into(), "sealed:sk-1".into())],
            },
            on,
            catalog: None,
            at: None,
            scope: Default::default(),
            signed_in: false,
        }
    }

    /// `library_server`, for the projects that have one of `ids`.
    fn only(id: &str, ids: &[&str]) -> Server {
        let ids = ids.iter().map(|id| (*id).to_owned()).collect();
        let mut server = library_server(id, true);
        server.scope.projects = trunkr_core::library_scope::ForProjects::Only(ids);
        server
    }

    /// #629: a helper asking for a library server hears its command with the key opened, with
    /// Trunkr's own tools switched off too; one that is off or gone starts nothing; and the
    /// window is never asked.
    #[test]
    fn a_helper_hears_what_a_library_server_runs_whatever_the_tools_switch_says() {
        let (tx, rx) = async_channel::unbounded();
        let data = tempfile::tempdir().unwrap();
        let library = Library { data: data.path().to_owned(), ..Library::default() };
        // From a list: npx is given its empty folder, which is there.
        let mut obsidian = library_server("obsidian", true);
        obsidian.catalog = Some("obsidian".into());
        *library.lock() = vec![obsidian, library_server("off", false)];
        let switch = on();
        let handler = super::handler(
            tx,
            Asking::default(),
            switch.clone(),
            (library.clone(), opener()),
            ANSWER_WAIT,
        );
        let handler = |pane, tool: &str, args: &_| handler(pane, tool, args, None);
        for tools_on in [true, false] {
            switch.store(tools_on, Ordering::Relaxed);
            // Trunkr's own server hears whether to offer its tools (Codex's included).
            let said = handler(1, TOOLS_ON, &json!({}));
            assert_eq!(said, Outcome::ok(if tools_on { "on" } else { "off" }));
            let told = handler(1, SPAWN, &mcp_library::spawn_args("obsidian"));
            let Some(Spawn::Program { command, args, env, .. }) =
                mcp_library::parse_spawn(&told.text)
            else {
                panic!("no command: {}", told.text)
            };
            assert_eq!((command.as_str(), args.len()), ("npx", 4));
            assert!(fs::read_dir(&args[1]).unwrap().next().is_none(), "{args:?}");
            assert_eq!(env, [("API_KEY".to_owned(), "sk-1".to_owned())]);
        }
        // Its row in the Library hears of a start, and of one that failed.
        handler(1, FAILED, &mcp_library::failed_args("obsidian", "no npx"));
        handler(1, FAILED, &mcp_library::failed_args("off", "no npx"));
        let starts: Vec<ServerStart> =
            std::iter::from_fn(|| library.starts.1.try_recv().ok()).collect();
        let started = ("obsidian".to_owned(), None);
        let why = Verdict::Failed("Did not start: no npx".into());
        let failed = ("obsidian".to_owned(), Some(why));
        assert_eq!(starts, [started.clone(), started, failed]);
        // And of one that was refused here.
        let mut locked = library_server("locked", true);
        let mcp_library::Run::Program { secrets, .. } = &mut locked.run else { unreachable!() };
        secrets[0].1 = "of another device".into();
        let before = std::mem::replace(&mut *library.lock(), vec![locked]);
        let told = handler(1, SPAWN, &mcp_library::spawn_args("locked"));
        assert!(told.is_error);
        let why = Verdict::Failed(told.text);
        assert_eq!(library.starts.1.try_recv(), Ok(("locked".to_owned(), Some(why))));
        *library.lock() = before;
        let runs = |pane: PaneId, id: &str| {
            let told = handler(pane, SPAWN, &mcp_library::spawn_args(id));
            assert!(!told.is_error, "{}", told.text);
            mcp_library::parse_spawn(&told.text) != Some(Spawn::Nothing)
        };
        assert!(!runs(1, "off") && !runs(1, "gone"));
        assert!(library.starts.1.is_empty(), "nothing started");
        // A pane of another project is not told how to start this one (#630), at the next start
        // after a change of its projects as well.
        library.projects().insert(2, vec!["shop".to_owned(), "agents".to_owned()]);
        assert!(runs(2, "obsidian"));
        *library.lock() = vec![only("obsidian", &["docs"])];
        assert!(!runs(2, "obsidian"));
        *library.lock() = vec![only("obsidian", &["agents"])];
        assert!(runs(2, "obsidian"));
        assert!(!runs(1, "obsidian"), "no project");
        // Removed: the very next start gets nothing.
        library.lock().clear();
        assert!(!runs(1, "obsidian"));
        assert!(rx.try_recv().is_err(), "the window was asked");
    }

    /// The servers a plugin names, but the About's (#1091), which goes with Trunkr's own.
    fn about_with_own(servers: Vec<String>) -> Vec<String> {
        let has = |name: &str| servers.iter().any(|s| s == name);
        let about = trunkr_core::agent_tools::ABOUT_SERVER;
        let own = trunkr_core::agent_tools::about_on() && has(names::TOOLS_PLUGIN);
        assert_eq!(has(about), own, "the About's server goes with Trunkr's own: {servers:?}");
        servers.into_iter().filter(|s| s != about).collect()
    }

    /// #629: the plugin's file names the library's live servers and Trunkr's own only while it
    /// is on, holds no key, and a pane is served while either is there.
    #[test]
    fn the_plugin_follows_the_library_and_the_tools_switch() {
        let data = tempfile::tempdir().unwrap();
        let (dir, socks) = (data.path().join(PLUGIN_DIR), data.path().join("socks"));
        let tools = AgentTools::new(dir, socks, opener());
        let plugin = tools.plugin_for(&[]).unwrap();
        let listed = || -> Vec<String> {
            let text = fs::read_to_string(plugin.join(".mcp.json")).unwrap();
            assert!(!text.contains("sk-1") && !text.contains("API_KEY"), "a key in the file");
            let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
            about_with_own(doc["mcpServers"].as_object().unwrap().keys().cloned().collect())
        };
        assert_eq!(listed(), [names::TOOLS_PLUGIN]);
        tools.set_library(vec![library_server("obsidian", true), library_server("off", false)]);
        assert_eq!(listed(), [names::TOOLS_PLUGIN, "obsidian"]);
        assert_eq!(tools.library().len(), 2);
        tools.set_on(false);
        assert!(tools.serves());
        assert_eq!(listed(), ["obsidian"], "Trunkr's own tools removed, the library stays");
        tools.set_library(vec![library_server("off", false)]);
        assert!(!tools.serves(), "nothing to hand a pane");
        tools.set_on(true);
        assert!(tools.serves());
    }

    /// The window on a thread: each request answered `said`, and its pane noted.
    fn window(rx: Receiver<ToolRequest>, said: &'static str) -> std::thread::JoinHandle<Vec<u64>> {
        std::thread::spawn(move || {
            let mut panes = Vec::new();
            while let Ok(request) = rx.recv_blocking() {
                panes.push(request.pane());
                let _ = request.reply().try_send(Outcome::ok(said));
            }
            panes
        })
    }

    fn on() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(true))
    }

    /// #471: the call waits for the user's answer and hears it.
    #[test]
    fn open_folder_waits_for_the_answer_and_refuses_anything_else() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let switch = on();
        let handler = handler(tx, asking.clone(), switch.clone(), ANSWER_WAIT);
        let window = window(rx, "The user agreed: the folder is open in a new tab.");
        let here = tempfile::tempdir().unwrap();
        let path = here.path().to_path_buf();
        let heard = handler(4, OPEN_FOLDER, &json!({"path": path}));
        assert_eq!(heard, Outcome::ok("The user agreed: the folder is open in a new tab."));
        asking.lock().remove(&4);
        let missing = path.join("nope");
        assert!(handler(4, OPEN_FOLDER, &json!({"path": missing})).is_error);
        assert!(handler(4, "rm_rf", &json!({})).is_error);
        // #472: switched off in Settings, every call is refused.
        switch.store(false, Ordering::Relaxed);
        assert_eq!(handler(4, OPEN_FOLDER, &json!({"path": path})), Outcome::error(SWITCHED_OFF));
        switch.store(true, Ordering::Relaxed);
        drop(handler);
        assert_eq!(window.join().unwrap(), [4], "nothing else reached the window");
        // No window at all: the call hears so, and asks nothing.
        let (tx, rx) = async_channel::unbounded();
        drop(rx);
        let gone = self::handler(tx, asking.clone(), on(), ANSWER_WAIT);
        assert_eq!(gone(4, OPEN_FOLDER, &json!({"path": path})), Outcome::error(UNREACHABLE));
        assert!(asking.lock().is_empty(), "a request that never got there asks nothing");
    }

    #[test]
    fn run_in_pane_waits_for_the_answer_and_shares_the_one_open_question() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), ANSWER_WAIT);
        let window = window(rx, "ran");
        let here = tempfile::tempdir().unwrap();
        let args = json!({"command": "npm run dev", "cwd": here.path()});
        assert_eq!(handler(3, RUN_IN_PANE, &args), Outcome::ok("ran"));
        // Until the click frees it (the window's part), the pane's question is taken.
        let folder = json!({"path": here.path()});
        assert_eq!(handler(3, OPEN_FOLDER, &folder), Outcome::error(STILL_ASKING));
        let two_lines = json!({"command": "ls\nrm -rf ~", "cwd": here.path()});
        assert!(handler(4, RUN_IN_PANE, &two_lines).is_error);
        drop(handler);
        assert_eq!(window.join().unwrap(), [3], "a refused command asks nothing");
    }

    /// `name_pane` asks nothing and passes an open question; `open_file` waits for the window too,
    /// and frees its pane's question when no card came of it.
    #[test]
    fn what_needs_no_card_waits_for_the_window_and_passes_an_open_question() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        asking.lock().insert(5);
        let handler = handler(tx, asking.clone(), on(), ANSWER_WAIT);
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(request) = rx.recv_blocking() {
                match request {
                    ToolRequest::NamePane { pane, name, reply } => {
                        seen.push(format!("{pane} {name}"));
                        reply.try_send(Outcome::ok("named")).unwrap();
                    }
                    // Dropped unanswered: the call hears so at once, not after the wait.
                    ToolRequest::OpenFile { pane, line, .. } => {
                        seen.push(format!("{pane} {line:?}"))
                    }
                    _ => panic!("a card"),
                }
            }
            seen
        });
        assert_eq!(handler(5, NAME_PANE, &json!({"name": " fixing login "})), Outcome::ok("named"));
        assert!(handler(5, NAME_PANE, &json!({"name": "a\nb"})).is_error);
        let here = tempfile::NamedTempFile::new().unwrap();
        let file = json!({"path": here.path(), "line": 7});
        assert_eq!(handler(5, OPEN_FILE, &file), Outcome::error(STILL_ASKING));
        asking.lock().remove(&5);
        let dropped = handler(5, OPEN_FILE, &file);
        assert_eq!(dropped, Outcome::error(UNREACHABLE));
        assert!(!asking.lock().contains(&5), "no card came of it");
        asking.lock().insert(5);
        let folder = json!({"path": here.path().parent().unwrap(), "line": 7});
        let refused = handler(5, OPEN_FILE, &folder);
        assert!(refused.is_error && refused.text.starts_with("No file"), "{refused:?}");
        drop(handler);
        assert_eq!(window.join().unwrap(), ["5 fixing login", "5 Some(7)"]);
        assert!(asking.lock().contains(&5), "the open question is still open");
    }

    /// #402: the profiles are read at once, past an open question; a run takes the pane's one
    /// question (its card, or the window frees it) and leaves itself most of the call's wait.
    #[test]
    fn list_ssh_profiles_goes_at_once_and_ssh_run_as_a_card() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), ANSWER_WAIT);
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(request) = rx.recv_blocking() {
                match request {
                    ToolRequest::ListSshProfiles { reply, .. } => {
                        seen.push("list".to_owned());
                        reply.try_send(Outcome::ok("[]")).unwrap();
                    }
                    ToolRequest::SshRun { profile, command, until, reply, .. } => {
                        let left = until.saturating_duration_since(Instant::now());
                        seen.push(format!("{profile}: {command} {}", left.as_secs() >= 40));
                        reply.try_send(Outcome::ok("ran")).unwrap();
                    }
                    _ => panic!("another tool"),
                }
            }
            seen
        });
        asking.lock().insert(2);
        let listed = handler(2, LIST_SSH_PROFILES, &json!({}));
        assert_eq!(listed, Outcome::ok("[]"), "an open question does not hold it up");
        let id = json!({"profile": "box", "command": "id"});
        assert_eq!(handler(2, SSH_RUN, &id), Outcome::error(STILL_ASKING));
        asking.lock().remove(&2);
        let run = json!({"profile": " box ", "command": "uptime"});
        assert_eq!(handler(2, SSH_RUN, &run), Outcome::ok("ran"));
        assert!(asking.lock().contains(&2), "the window frees it");
        assert!(handler(3, SSH_RUN, &json!({"profile": "box"})).is_error, "no command");
        drop(handler);
        assert_eq!(window.join().unwrap(), ["list", "box: uptime true"]);
    }

    /// #616: `open_workspace` is a card, which holds the pane's one question; no name asks nothing.
    #[test]
    fn open_workspace_is_a_card_and_a_missing_name_asks_nothing() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), ANSWER_WAIT);
        let window = window(rx, "opened");
        assert!(handler(5, OPEN_WORKSPACE, &json!({"name": " "})).is_error);
        assert_eq!(handler(5, OPEN_WORKSPACE, &json!({"name": "api"})), Outcome::ok("opened"));
        assert!(asking.lock().contains(&5), "a card: the click frees it");
        drop(handler);
        assert_eq!(window.join().unwrap(), [5], "the missing name never reached the window");
    }

    /// #627: closing is a card, which holds the pane's one question: a pane by its name, a tab by
    /// a name or, with none, the asking pane's own. A blank name asks nothing.
    #[test]
    fn close_pane_and_close_tab_are_cards() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), ANSWER_WAIT);
        let window = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(request) = rx.recv_blocking() {
                match request {
                    ToolRequest::ClosePane { pane, name, reply } => {
                        seen.push(format!("{pane} pane {name}"));
                        reply.try_send(Outcome::ok("closed")).unwrap();
                    }
                    ToolRequest::CloseTab { pane, name, reply } => {
                        seen.push(format!("{pane} tab {name:?}"));
                        reply.try_send(Outcome::ok("closed")).unwrap();
                    }
                    _ => panic!("another tool"),
                }
            }
            seen
        });
        assert!(handler(5, CLOSE_PANE, &json!({})).is_error, "no name, no pane");
        assert!(handler(5, CLOSE_TAB, &json!({"name": " "})).is_error, "blank is not its own tab");
        assert_eq!(handler(5, CLOSE_PANE, &json!({"pane": " build "})), Outcome::ok("closed"));
        assert!(asking.lock().contains(&5), "a card: the click frees it");
        assert_eq!(handler(5, CLOSE_TAB, &json!({})), Outcome::error(STILL_ASKING));
        assert_eq!(handler(6, CLOSE_TAB, &json!({})), Outcome::ok("closed"));
        assert_eq!(handler(7, CLOSE_TAB, &json!({"name": "Api"})), Outcome::ok("closed"));
        drop(handler);
        let want = ["5 pane build", "6 tab None", "7 tab Some(\"Api\")"];
        assert_eq!(window.join().unwrap(), want);
    }

    /// An `ssh_run` unanswered in time is the agent's to call again: a later Allow runs nothing.
    #[test]
    fn an_ssh_run_unanswered_in_time_is_called_again() {
        let (tx, _window) = async_channel::unbounded();
        let handler = handler(tx, Asking::default(), on(), Duration::from_millis(20));
        let run = json!({"profile": "box", "command": "uptime"});
        assert_eq!(handler(7, SSH_RUN, &run), Outcome::ok(SSH_NO_ANSWER));
    }

    /// No click in time: the agent hears so, and the pane's question stays taken until the click.
    #[test]
    fn a_card_unanswered_in_time_keeps_its_question() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), Duration::from_millis(20));
        let here = tempfile::tempdir().unwrap();
        let heard = handler(6, OPEN_FOLDER, &json!({"path": here.path()}));
        assert_eq!(heard, Outcome::ok(NO_ANSWER_YET));
        assert!(asking.lock().contains(&6), "the card is still up");
        assert!(rx.try_recv().is_ok(), "it reached the window");
    }

    /// #1091: the About server's start, after a card the user answered too late, hears only what
    /// the window says of the About: the late answer waits for the agent's own next call.
    #[test]
    fn the_about_start_leaves_a_late_answer_to_the_agents_next_call() {
        if !Flags::this_build().workspace_about {
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), Duration::from_millis(20));
        let here = tempfile::tempdir().unwrap();
        let heard = handler(6, OPEN_FOLDER, &json!({"path": here.path()}));
        assert_eq!(heard, Outcome::ok(NO_ANSWER_YET));
        let card = rx.recv_blocking().unwrap();
        card.reply().try_send(Outcome::ok("The user agreed: it is open.")).unwrap();
        asking.lock().remove(&6);
        let window = window(rx, "the About");
        let start = handler(6, trunkr_core::workspace_about::START, &json!({}));
        assert_eq!(start, Outcome::ok("the About"));
        let next = handler(6, NAME_PANE, &json!({"name": "x"}));
        assert!(next.text.contains("The user agreed: it is open."), "{next:?}");
        drop(handler);
        assert_eq!(window.join().unwrap(), [6, 6]);
    }

    /// Every project has a plugin folder of its own, naming only its servers, which follows the
    /// library: a server at an address that is limited to another project while a pane is open is
    /// gone for the next Claude Code started there.
    #[test]
    fn a_projects_plugin_folder_names_its_own_servers_and_follows_the_library() {
        let data = tempfile::tempdir().unwrap();
        let plugin = data.path().join(PLUGIN_DIR);
        let tools = AgentTools::new(plugin.clone(), data.path().join("socks"), opener());
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|i| (*i).to_owned()).collect() };
        let (shop, docs) = (ids(&["shop", "agents"]), ids(&["docs"]));
        let mut codexs = library_server("codexs", true);
        codexs.scope.set_agent(CLAUDE, false);
        let address = |projects: Option<&[&str]>| {
            let mut server = projects.map_or(library_server("web", true), |p| only("web", p));
            let url = "https://mcp.example/mcp".into();
            server.run = mcp_library::Run::Url { url, secrets: Vec::new() };
            server
        };
        let library =
            vec![library_server("git", true), address(None), codexs, library_server("off", false)];
        tools.set_library(library);
        let listed = |dir: &Path| -> Vec<String> {
            let text = fs::read_to_string(dir.join(".mcp.json")).unwrap();
            let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
            about_with_own(doc["mcpServers"].as_object().unwrap().keys().cloned().collect())
        };
        let (of_shop, of_docs) =
            (tools.plugin_for(&shop).unwrap(), tools.plugin_for(&docs).unwrap());
        assert_ne!(of_docs, of_shop);
        assert_eq!(of_docs.file_name().unwrap(), PLUGIN_DIR, "named so that a child drops it");
        assert!(of_docs.join(".claude-plugin/plugin.json").is_file());
        for dir in [&of_shop, &of_docs] {
            assert_eq!(listed(dir), [names::TOOLS_PLUGIN, "git", "web"]);
        }
        // The same folder with another tab saved in the project since, and one of its own for a
        // tab outside every project.
        assert_eq!(tools.plugin_for(&ids(&["docs", "more"])), Some(of_docs.clone()));
        let loose = tools.plugin_for(&[]).unwrap();
        assert!(loose != of_docs && loose != of_shop);
        let names_of = |servers: Vec<Server>| servers.into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(names_of(tools.library_for(&shop, "codex")), ["git", "web", "codexs", "off"]);
        // The address for the shop alone, both panes open.
        tools.set_library(vec![library_server("git", true), address(Some(&["agents"]))]);
        assert_eq!(listed(&of_shop), [names::TOOLS_PLUGIN, "git", "web"]);
        assert_eq!(listed(&of_docs), [names::TOOLS_PLUGIN, "git"]);
        // The library changes, the tools go: every folder follows.
        tools.set_library(vec![library_server("git", false), only("notes", &["docs"])]);
        tools.set_on(false);
        assert_eq!(listed(&of_docs), ["notes"]);
        assert_eq!((listed(&of_shop), listed(&loose)), (Vec::new(), Vec::new()));
        // A pane is served only where something is left for it.
        assert!(tools.serves_for(&docs) && !tools.serves_for(&shop) && !tools.serves_for(&[]));
        // The next run (#765): the project's folder is where a pane that ran on names it, with
        // everything given to the project since.
        let next = AgentTools::new(plugin, data.path().join("socks"), opener());
        assert_eq!(next.plugin_for(&docs), Some(of_docs));
    }

    /// Trunkr's own entry from before the rename is replaced by the same click, and a server of
    /// the Library that had today's name goes, as it goes by another id now.
    #[test]
    fn a_click_replaces_codexs_former_entries() {
        use names::{OLD_TOOLS_PLUGIN, OLD_TOOLS_SOCK_VAR, OLD_TOOLS_TOKEN_VAR};
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("config.toml");
        let entry = |name: &str, args: &str| {
            format!(
                "[mcp_servers.{name}]\ncommand = \"/old/helper\"\nargs = [{args}]\n\
                 env_vars = [\"{OLD_TOOLS_SOCK_VAR}\", \"{OLD_TOOLS_TOKEN_VAR}\"]\n\n"
            )
        };
        let own = "\"--mcp\", \"stdio\"";
        let was = "model = \"gpt-6\"\n\n".to_owned()
            + &entry(OLD_TOOLS_PLUGIN, own)
            + &entry("trunkr", "\"--mcp-run\", \"trunkr\"");
        fs::write(&file, &was).unwrap();
        let helper = "/app/trunkr-askpass";
        assert_eq!(write_codex(&file, helper), Ok(true));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("model = \"gpt-6\"\n"), "{text}");
        assert_eq!(text.matches("[mcp_servers.").count(), 1, "{text}");
        assert_eq!(text.matches(helper).count(), 1, "{text}");
        for gone in [OLD_TOOLS_PLUGIN, OLD_TOOLS_SOCK_VAR, OLD_TOOLS_TOKEN_VAR, "--mcp-run"] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
        assert_eq!(write_codex(&file, helper), Ok(false), "written twice");
    }

    /// Claude Code keeps "don't ask again" in the project's own file: both files of a folder
    /// count, neither is written, and what does not read is no rule.
    #[test]
    fn claudes_rules_are_read_from_both_files_of_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join(".claude");
        assert!(!claude_has_former_rules(&claude), "no folder");
        fs::create_dir(&claude).unwrap();
        fs::write(claude.join("settings.json"), "{ half").unwrap();
        assert!(!claude_has_former_rules(&claude));
        let plugin = names::OLD_TOOLS_PLUGIN;
        let rule = format!("mcp__plugin_{plugin}_{plugin}__open_folder");
        let rules = serde_json::json!({"permissions": {"allow": [rule]}}).to_string();
        fs::write(claude.join("settings.local.json"), &rules).unwrap();
        assert!(claude_has_former_rules(&claude));
        assert_eq!(fs::read_to_string(claude.join("settings.local.json")).unwrap(), rules);
    }

    #[test]
    fn a_pane_asks_one_thing_at_a_time() {
        let data = tempfile::tempdir().unwrap();
        let mut tools =
            AgentTools::new(data.path().join("plugin"), data.path().join("socks"), opener());
        let handler =
            handler(tools.tx.clone(), tools.asking.clone(), tools.on.clone(), ANSWER_WAIT);
        let _window = window(tools.take_requests().unwrap(), "asked");
        let path = json!({"path": data.path()});
        assert_eq!(handler(1, OPEN_FOLDER, &path), Outcome::ok("asked"));
        assert_eq!(handler(1, OPEN_FOLDER, &path), Outcome::error(STILL_ASKING));
        assert_eq!(handler(2, OPEN_FOLDER, &path), Outcome::ok("asked"), "another pane may ask");
        tools.answered(1);
        assert_eq!(handler(1, OPEN_FOLDER, &path), Outcome::ok("asked"));
        // A restart drops the pane's token, not its open question.
        tools.drop_pane(2);
        assert_eq!(handler(2, OPEN_FOLDER, &path), Outcome::error(STILL_ASKING));
    }

    /// A window that holds every card's reply, as a card that is up until the user clicks, and
    /// answers `read_output` at once with "done".
    fn holding_window(rx: Receiver<ToolRequest>) -> Arc<Mutex<Vec<Reply>>> {
        let held = Arc::new(Mutex::new(Vec::new()));
        let cards = held.clone();
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv_blocking() {
                match request {
                    ToolRequest::ReadOutput { reply, .. } => {
                        let _ = reply.try_send(Outcome::ok("done"));
                    }
                    card => cards.lock().unwrap().push(card.reply().clone()),
                }
            }
        });
        held
    }

    /// The reply of the oldest card the window holds, once it is there (at most 5 s).
    fn first_card(cards: &Mutex<Vec<Reply>>) -> Reply {
        for _ in 0..500 {
            let mut held = cards.lock().unwrap();
            if !held.is_empty() {
                return held.remove(0);
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no card reached the window");
    }

    const AGREED: &str = "The user agreed: the folder is open in a new tab.";

    /// #639: a click after the call stopped waiting reaches the pane's next call of any tool,
    /// once; another pane hears nothing of it.
    #[test]
    fn a_late_answer_reaches_the_next_call_once() {
        let (tx, rx) = async_channel::unbounded();
        let asking = Asking::default();
        let handler = handler(tx, asking.clone(), on(), Duration::from_millis(50));
        let cards = holding_window(rx);
        let here = tempfile::tempdir().unwrap();
        let read = json!({});
        assert_eq!(
            handler(6, OPEN_FOLDER, &json!({"path": here.path()})),
            Outcome::ok(NO_ANSWER_YET)
        );
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"), "nothing clicked yet");
        // The click: the card's answer, and the pane's question free again.
        first_card(&cards).try_send(Outcome::ok(AGREED)).unwrap();
        asking.lock().remove(&6);
        assert_eq!(handler(7, READ_OUTPUT, &read), Outcome::ok("done"), "another pane's");
        let earlier = trunkr_core::agent_tools::EARLIER;
        let heard = handler(6, READ_OUTPUT, &read);
        assert_eq!(heard, Outcome::ok(format!("{earlier}{AGREED}\n\ndone")));
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"), "said once");
    }

    /// #639: the same call again while its card is up waits for that card instead of being
    /// refused, and after the click hears the answer without a second card; another call that
    /// needs a card is refused as before, and so is every call while the tools are off.
    #[test]
    fn a_repeated_call_waits_for_its_card() {
        let data = tempfile::tempdir().unwrap();
        let mut tools =
            AgentTools::new(data.path().join("plugin"), data.path().join("socks"), opener());
        let (tx, asking, on) = (tools.tx.clone(), tools.asking.clone(), tools.on.clone());
        let handler = handler(tx.clone(), asking.clone(), on.clone(), Duration::from_millis(300));
        // The same listener with all the time a call has: for a repeat that waits for the click.
        let patient = super::handler(tx, asking, on, (Library::default(), opener()), ANSWER_WAIT);
        let cards = holding_window(tools.take_requests().unwrap());
        let here = tempfile::tempdir().unwrap();
        let open = json!({"path": here.path()});
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::ok(NO_ANSWER_YET));
        let other = json!({"path": data.path()});
        assert_eq!(handler(6, OPEN_FOLDER, &other), Outcome::error(STILL_ASKING));
        // Unanswered again: it says so, and the next repeat waits once more.
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::ok(NO_ANSWER_YET));
        let card = first_card(&cards);
        tools.set_on(false);
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::error(SWITCHED_OFF));
        tools.set_on(true);
        let click = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            card.try_send(Outcome::ok(AGREED)).unwrap();
        });
        assert_eq!(
            patient(6, OPEN_FOLDER, &open, None),
            Outcome::ok(AGREED),
            "it waited for the card"
        );
        click.join().unwrap();
        assert!(cards.lock().unwrap().is_empty(), "no second card");
        tools.answered(6);
        let read = json!({});
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"), "heard already");
        // Clicked before the repeat: the repeat is answered, with no second card (it would wait
        // for that one and hear "No answer yet").
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::ok(NO_ANSWER_YET));
        first_card(&cards).try_send(Outcome::ok(AGREED)).unwrap();
        tools.answered(6);
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::ok(AGREED));
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"), "said once");
        // The same arguments in another order are the same call.
        let (ab, ba) = (json!({"a": 1, "b": [2]}), json!({"b": [2], "a": 1}));
        assert_ne!(ab.to_string(), ba.to_string(), "kept in their order");
        assert_eq!(call_of(OPEN_URL, &ab), call_of(OPEN_URL, &ba));
    }

    /// #639: a pane that starts again hears nothing of its old session's card, whether it
    /// started again while the call still waited or after it gave up.
    #[test]
    fn a_new_session_hears_nothing_of_the_old_card() {
        let data = tempfile::tempdir().unwrap();
        let mut tools =
            AgentTools::new(data.path().join("plugin"), data.path().join("socks"), opener());
        let wait = Duration::from_millis(300);
        let handler = handler(tools.tx.clone(), tools.asking.clone(), tools.on.clone(), wait);
        let cards = holding_window(tools.take_requests().unwrap());
        let open = json!({"path": data.path()});
        let read = json!({});
        std::thread::scope(|s| {
            let call = s.spawn(|| handler(6, OPEN_FOLDER, &open));
            let card = first_card(&cards);
            tools.drop_pane(6);
            assert_eq!(call.join().unwrap(), Outcome::ok(NO_ANSWER_YET));
            assert!(card.try_send(Outcome::ok(AGREED)).is_err(), "kept for the new session");
        });
        tools.answered(6);
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"));
        assert_eq!(handler(6, OPEN_FOLDER, &open), Outcome::ok(NO_ANSWER_YET));
        let card = first_card(&cards);
        tools.drop_pane(6);
        assert!(card.try_send(Outcome::ok(AGREED)).is_err(), "nobody waits for the old card");
        assert_eq!(handler(6, READ_OUTPUT, &read), Outcome::ok("done"));
    }

    /// #639: `run_in_pane` with `replace` asks to start that pane again; with `ssh` too it is
    /// refused before anything is asked.
    #[test]
    fn run_in_pane_with_replace_names_the_pane() {
        let (tx, rx) = async_channel::unbounded();
        let handler = handler(tx, Asking::default(), on(), ANSWER_WAIT);
        let window = std::thread::spawn(move || match rx.recv_blocking() {
            Ok(ToolRequest::ReplacePane { target, command, reply, .. }) => {
                reply.try_send(Outcome::ok(format!("{target}: {command}"))).unwrap();
            }
            _ => panic!("another request"),
        });
        let both = json!({"command": "npm run dev", "replace": "dev", "ssh": "box"});
        assert!(handler(3, RUN_IN_PANE, &both).is_error);
        let here = tempfile::tempdir().unwrap();
        let args = json!({"command": "npm run dev", "cwd": here.path(), "replace": " dev "});
        assert_eq!(handler(3, RUN_IN_PANE, &args), Outcome::ok("dev: npm run dev"));
        drop(handler);
        window.join().unwrap();
    }
}
