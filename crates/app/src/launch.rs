//! What a pane is started with: its shell, folder, environment and run-on-open lines, from the
//! pane's own picks and the settings, by the rules of `trunkr_core::shell`, and its account's
//! variables (`trunkr_pulse::accounts`); what a Codex or OpenCode account needs on the disk comes
//! there on the thread that starts the shell ([`Launch::make_ready`]). An SSH pane starts the
//! system ssh instead: no shell, no account, its stored password through askpass or else the
//! screen-reading autofill, and its run-on-open lines typed after login. With Pulse on a local pane
//! also names the folder of the OpenCode plugin (`trunkr_pulse::opencode`). With the agent tools
//! (flag `AGENT_TOOLS`) a local pane names their Claude Code plugin, gets its token
//! (`crate::agent_tools`), and gives OpenCode their server in `OPENCODE_CONFIG_CONTENT` (#445). A
//! command not confirmed on this device (one that came through Settings Sync or from outside
//! Trunkr, `trunkr_core::confirmed_commands`, #500, #864) is not typed: the pane starts without it
//! and says which one waits ([`Launch::held`]). An agent's pane is made by
//! [`Launcher::agent_launch`].

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value};
use trunkr_account::mcp_sign_in::store::SignIns;
use trunkr_askpass::relay::SshRelay;
use trunkr_askpass::service::{Askpass, HelperAt, app_helper, installed_helper, probe_ssh_version};
use trunkr_config::paths::{
    home_dir, home_env, home_name, instance_key, pane_queue_dir, queue_root, trunkr_home,
};
use trunkr_config::repair::Config;
use trunkr_core::agent_tools::{
    HELPER_VAR, OPENCODE_CONTENT_VAR, PLUGIN_DIR, PLUGIN_DIRS_VAR, TOOL_VARS,
};
use trunkr_core::agents::{AGENTS, AgentDef, Home, Mode, start_line_as_set};
use trunkr_core::confirmed_commands;
use trunkr_core::flags::Flags;
use trunkr_core::layout::{self, PaneId};
use trunkr_core::library_items::{self, Installed, Kind};
use trunkr_core::mcp_library;
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_core::permission_mode::MODES;
use trunkr_core::projects::Place;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::shell::{
    CachedWhich, Once, PaneLaunch, Pulse, ShellEnv, ShellKind, ShellSpec, missing_shell, once,
    pane_env, resolve_shell, resolve_spawn_cwd, resolve_start_command, shell_is_here, shell_label,
    shells_offered, spawn_shell_kind, start_command_lines,
};
use trunkr_core::ssh::{
    ForClaude, InFolder, SshRef, folder_refusal, identity_file_on_disk, is_valid_session_id,
    key_folder_problem, label, ref_refusal, resolve_spawn, spawn_refusal, target_list,
};
use trunkr_core::ssh_config::{PathEnv, Tokens, normalize_ssh_path};
use trunkr_core::ssh_guard::{Route, SshGuards, init_steps};
use trunkr_core::ssh_reconnect::ExitReason;
use trunkr_core::workspace_about::There;
use trunkr_pulse::accounts::{
    Prepare, SystemHomes, Vars, account_env, accounts_of, agent_of, candidates, default_of,
    fullscreen_env, home_has_project_settings, home_settings_win, picks_itself,
};
use trunkr_pulse::carry::Side;
use trunkr_pulse::failover::Candidate;
use trunkr_pulse::remote_hooks::{self, Tells};
use trunkr_pulse::{Agent, codex, opencode};
use trunkr_secrets::{SafeStorage, decode_stored_key};
use trunkr_term::{SpawnSpec, on_network};
use zeroize::Zeroizing;

use crate::agent_tools::{AgentTools, ServerStart, ToolRequest};
use crate::folder_move::Kept;
use crate::holders::{Holders, KeptTools, MAY_RUN, RunsOn};
use crate::pane_start::PaneStart;

/// A shell ready to start, and the lines to type into it once it runs.
pub struct Launch {
    pub spec: SpawnSpec,
    pub lines: Vec<String>,
    /// Why the pane's account could not be applied (a bad id, a key that does not open, a config
    /// Codex cannot run with). The shell then starts without it and types no run-on-open lines, so
    /// no agent runs under another account; the header says why.
    pub account_error: Option<String>,
    /// What its account needs before the shell starts ([`Launch::make_ready`]).
    pub ready: Option<Ready>,
    /// An SSH pane's guards: its stored password when askpass cannot answer, its lines to type
    /// after login.
    pub guards: Option<SshGuards>,
    /// An SSH pane: the name its header shows in place of the folder.
    pub ssh_label: Option<String>,
    /// The command it would have typed, which is not confirmed on this device (#500): it starts
    /// without it until the user's click.
    pub held: Option<String>,
    /// Where its program runs apart from the app (#765, flag `KEEP_TERMINALS`): a holder of its
    /// own for this leaf. `None`: in the app's pty, as before.
    pub keep: Option<Keep>,
    /// The size it starts in, once its pane has one.
    pub start: PaneStart,
    /// The program that had its conversation until now: two at once would tear it apart.
    pub after: Option<trunkr_process::Gone>,
    /// Its folder is on another computer, and nobody has looked there yet: that may take some 20 s
    /// ([`Launch::make_ready`]).
    pub far: Option<Far>,
}

/// What a start does by what it finds on another computer.
#[derive(Default)]
pub struct Far {
    /// The worktree its tab is in, and where the pane belongs once that is gone
    /// ([`Launch::comes_from`]).
    back: Option<(PathBuf, PathBuf)>,
    /// The conversation its agent may find there.
    pub resume: Option<LateResume>,
}

/// The lines that go on with a conversation, for a folder in which `finds` says that the agent finds
/// it. It looks at that folder.
pub struct LateResume {
    pub lines: Vec<String>,
    pub finds: Box<dyn FnOnce(&Path) -> bool + Send>,
}

/// A launch that does not start, as its folder is not there ([`NOT_HERE`]).
#[derive(Debug, PartialEq)]
pub struct Gone {
    /// Its tab's worktree is gone, and the folder where the pane belongs then is there
    /// ([`Launch::comes_from`]).
    pub goes_back: bool,
}

/// What an account needs on the disk, and the environment of a pane that goes without it.
pub struct Ready {
    prepare: Prepare,
    without: Vars,
}

impl Launch {
    /// The pane is in a tab on `place`: where that worktree is gone, it belongs where the tab came from
    /// with its agent.
    pub fn comes_from(&mut self, place: Option<&Place>) {
        if let Some(far) = &mut self.far {
            let back = |place: &Place| {
                let from = place.back_from(&self.spec.cwd.to_string_lossy())?;
                Some((PathBuf::from(&place.folder), PathBuf::from(from)))
            };
            far.back = place.and_then(back);
        }
    }

    /// Looks at its folder, where the launcher did not. Then gives its account what that needs on the
    /// disk; where that fails, the shell starts without the account, as for one that cannot be
    /// applied. Never on the UI's thread.
    pub fn make_ready(&mut self) -> Result<(), Gone> {
        if let Some(far) = self.far.take() {
            self.look_there(far)?;
        }
        if let Some(gone) = self.after.take()
            && !gone.wait(LEAVES)
        {
            log::warn!("a pane starts while its last agent has not ended yet");
        }
        let Some(Ready { prepare, without }) = self.ready.take() else { return Ok(()) };
        if let Err(e) = prepare.run() {
            log::warn!("a pane starts without its account: {e}");
            self.account_error = Some(e);
            self.spec.env = without;
            self.lines = Vec::new();
            self.held = None;
        }
        Ok(())
    }

    /// The looks at its folder on another computer that the launcher left to its start.
    fn look_there(&mut self, far: Far) -> Result<(), Gone> {
        let cwd = &self.spec.cwd;
        if answers(cwd, &self.start, Path::is_dir) {
            if let Some(LateResume { lines, finds }) = far.resume
                && answers(cwd, &self.start, finds)
            {
                self.lines = lines;
            }
            return Ok(());
        }
        // An ssh runs from anywhere: it goes on as [`Launcher::launch_ssh`] does here.
        if self.ssh_label.is_some() {
            self.spec.cwd = home_dir().unwrap_or_default();
            return Ok(());
        }
        let goes_back = far.back.is_some_and(|(worktree, back)| {
            answers(&worktree, &self.start, is_gone) && answers(&back, &self.start, Path::is_dir)
        });
        Err(Gone { goes_back })
    }
}

/// Whether `folder` was removed, and is not just out of reach: then its drive or share does not
/// answer, or a link on the way leads nowhere now. Asks from the top down, so a server that is off
/// only once.
fn is_gone(folder: &Path) -> bool {
    let way: Vec<&Path> = folder.ancestors().collect();
    let missing = way.into_iter().rev().find(|at| !at.is_dir());
    let is_removed =
        |at: &Path| at.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    missing.is_some_and(|at| at.parent().is_some() && is_removed(at))
}

/// What `look` says of `folder` on another computer. A server that does not answer is waited for on
/// a thread of its own: a start that nobody wants any more, as the pane started again or the app
/// ends, is over at once.
fn answers(
    folder: &Path,
    start: &PaneStart,
    look: impl FnOnce(&Path) -> bool + Send + 'static,
) -> bool {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (send, there) = channel();
    let folder = folder.to_owned();
    let look = move || {
        let _ = send.send(look(&folder));
    };
    if let Err(e) = std::thread::Builder::new().name("far-folder".into()).spawn(look) {
        log::error!("a pane's folder: no thread to look for it: {e}");
        return false;
    }
    loop {
        match there.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(there) => return there,
            Err(RecvTimeoutError::Timeout) if !start.is_unwanted() => {}
            Err(_) => return false,
        }
    }
}

/// Whether `folder` is there, as far as the UI's thread may ask: one on another computer counts as
/// there until its pane starts ([`Launch::far`]).
pub fn is_there(folder: &Path) -> bool {
    on_network(folder) || folder.is_dir()
}

/// What is left to look at as `pane` starts.
fn far(pane: &PaneLaunch) -> Option<Far> {
    pane.cwd.as_deref().filter(|cwd| on_network(cwd)).map(|_| Far::default())
}

/// A pane's holder to be (#765): the data folder's holders and the leaf's id.
#[derive(Clone)]
pub struct Keep {
    pub holders: Arc<Holders>,
    pub leaf: String,
    /// The account its program is to run on.
    pub account: Option<String>,
}

/// How long the last agent of a pane may take to end; it is killed long before.
const LEAVES: std::time::Duration = std::time::Duration::from_secs(5);

/// Why a pane whose folder is not there does not start: its commands would run in the home folder.
pub const NOT_HERE: &str = concat!("The folder is not on ", trunkr_core::here!());

/// What the choice is called that leaves the account to the app: the one with the most room.
pub const AUTOMATIC: &str = "Automatic";

/// The setting "Open agents as a chat": absent means off.
pub const AGENT_CHAT: &str = "agentChat";

type Which = Box<dyn Fn(&str) -> Option<PathBuf>>;
/// Opens a stored secret (`apiKeyEnc`, `passwordEnc`). Shared with askpass, which opens a
/// password on its own thread at the moment of the answer.
type Decrypt = Arc<dyn Fn(&str) -> Option<Zeroizing<String>> + Send + Sync>;
/// Decides an SSH pane's [`Route`] from its ssh and arguments, off the spawn path.
type RouteCheck = Box<dyn Fn(&Route, &Path, &[String])>;
/// Gives the login accounts' folders what they need ([`crate::pulse::heal_profiles`]).
type HealAccounts = Box<dyn Fn(&Config)>;
/// What the launcher takes from this machine (tests hand in their own).
struct Machine {
    /// The app's folder in the home folder and this app's instance key: where the panes' prompt
    /// queues are.
    queues: Option<(PathBuf, String)>,
    home: PathBuf,
    /// A run with a home of its own ([`home_env`]): its panes' programs find that one. Said here
    /// too, not only in the app's own environment: on Windows a pane reads the user's variables
    /// from the registry, over the app's.
    home_env: Vars,
    which: Which,
    /// Where the agents keep what is no account's, and what the app inherited of a pane's account.
    system: SystemHomes,
    /// Opens an API-key account's stored key (`apiKeyEnc`) or a profile's password.
    decrypt: Decrypt,
    /// Where askpass's broker listens (its socket's folder off Windows); `None`: no askpass.
    askpass_dir: Option<PathBuf>,
    route: RouteCheck,
    heal_accounts: HealAccounts,
    /// The OpenCode plugin's folder; `None`: the panes name none.
    opencode: Option<PathBuf>,
    /// The agent tools' plugin folder (flag `AGENT_TOOLS`); `None`: the panes get no tools.
    tools: Option<PathBuf>,
    /// The data folder that holds the library's skills and plugins (flag `MCP_LIBRARY`, #637),
    /// absolute; `None`: the panes name none.
    library: Option<PathBuf>,
}

/// The settings every pane starts from: read at startup, and again whenever the config changes
/// ([`Launcher::reload`]).
pub struct Launcher {
    shell: ShellKind,
    start_command: Option<String>,
    /// `--run`, which stands in for the setting's command.
    run: Option<String>,
    pulse: Pulse,
    queues: Option<(PathBuf, String)>,
    home: PathBuf,
    home_env: Vars,
    which: CachedWhich<Which>,
    system: SystemHomes,
    decrypt: Decrypt,
    /// The accounts of every agent that has some, agent by agent (`accounts_of`).
    accounts: Vec<Value>,
    /// The account a new pane gets, by its agent's id.
    defaults: Vec<(&'static str, String)>,
    /// The same where the app picks it ("Automatic"): `None` is the agent's own login.
    picks: Vec<(&'static str, Option<String>)>,
    /// It picks Claude Code's.
    automatic: bool,
    /// `~/.claude` holds settings a login account's pane in the home folder reads over its own
    /// (#298): looked at with the accounts, at the start and at every config change.
    home_settings: bool,
    askpass_dir: Option<PathBuf>,
    /// Started at the first SSH pane: a broker nobody asks costs a listener for nothing.
    askpass: OnceCell<Arc<Askpass>>,
    route: RouteCheck,
    heal_accounts: HealAccounts,
    /// The SSH exit relay every ssh spawn runs behind; `None`: plain ssh.
    relay: Option<SshRelay>,
    /// Where an SSH pane's helper is ([`installed_helper`]; a test's own): looked up once per
    /// spawn, for its askpass lease and its relay alike (#852).
    helper: HelperAt,
    /// The OpenCode plugin's folder, and whether the plugin is in place there: put there at the
    /// first pane with Pulse on (Pulse can be switched on later), once.
    opencode: Option<PathBuf>,
    opencode_ready: OnceCell<bool>,
    /// The agent tools (flag `AGENT_TOOLS`), with a socket folder to listen in.
    tools: Option<AgentTools>,
    /// The commands that run here (#500): the app's [`crate::config::Confirmed`], handed in with
    /// [`Launcher::set_confirmed`]. Never read from the config, whose entries only the start can
    /// open (#864).
    confirmed: Vec<String>,
    /// The agents that are installed, each with its command: the app's [`crate::agents::Agents`],
    /// handed in with [`Launcher::set_agents`].
    agents: Vec<(&'static AgentDef, &'static str)>,
    /// `settings.agentModes`: how much an agent may do without asking, by its id.
    agent_modes: Map<String, Value>,
    /// `settings.agentChat`: an agent opens as a chat where it can be one.
    agent_chat: bool,
    /// The data folder of the library's skills and plugins ([`Machine::library`]), and what is
    /// installed there (#637): a local pane's Claude Code loads what its project gets.
    library: Option<PathBuf>,
    skills: Vec<Installed>,
    plugins: Vec<Installed>,
    /// The data folder's holders (#765, flag `KEEP_TERMINALS`), for the run that owns it: every
    /// pane's program runs in one. `None`: in the app's pty.
    holders: Option<Arc<Holders>>,
    runs_on: RunsOn,
}

/// The ids of the agents that can have accounts.
fn agents_with_accounts() -> impl Iterator<Item = &'static str> {
    AGENTS.iter().filter(|def| def.home.is_some()).map(|def| def.id)
}

/// The accounts of all of them.
fn every_account(config: &Config) -> Vec<Value> {
    agents_with_accounts().flat_map(|agent| accounts_of(config, agent)).collect()
}

impl Launcher {
    /// `run`: `--run`, the run-on-open command in place of the setting's. `data_dir`: the data
    /// folder this app runs on (`--data-dir`, else the user's), which keys the prompt queues and
    /// holds askpass's socket and the SSH exit relay's captures; `None`: none of them.
    pub fn new(config: &Config, run: Option<String>, data_dir: Option<&Path>) -> Launcher {
        let system = crate::agents::system_homes();
        for (key, _) in &system.scrub {
            log::info!("{key} inherited from a Trunkr pane: the panes go without");
        }
        let machine = Machine {
            queues: trunkr_home().zip(data_dir.map(instance_key)),
            home: home_dir().unwrap_or_default(),
            home_env: home_env(),
            which: Box::new(trunkr_term::which),
            system,
            // The data folder's key, which sealed its secrets; a `--data-dir` folder has its own.
            decrypt: {
                let dir = data_dir.map(Path::to_path_buf);
                Arc::new(move |enc: &str| {
                    let storage = SafeStorage::open_read_only(dir.as_deref()?).ok()?;
                    decode_stored_key(&storage, enc).ok()
                })
            },
            // A folder of its own: made 0700 off Windows, and swept of dead sockets.
            askpass_dir: data_dir.map(|dir| dir.join("askpass")),
            route: Box::new(check_route),
            heal_accounts: Box::new(|config| {
                crate::pulse::heal_profiles(config);
            }),
            // A folder the user set is theirs: then OpenCode reports nothing (spec decision 4).
            opencode: data_dir.map(opencode::config_dir).filter(|_| {
                let inherited = std::env::var(opencode::CONFIG_DIR_VAR).ok();
                opencode::may_set(inherited.as_deref())
            }),
            // Absolute: Claude Code skips a relative folder.
            tools: data_dir
                .filter(|_| Flags::this_build().agent_tools)
                .and_then(|dir| std::path::absolute(dir).ok())
                .map(|dir| dir.join(PLUGIN_DIR)),
            library: data_dir
                .filter(|_| Flags::this_build().mcp_library)
                .and_then(|dir| std::path::absolute(dir).ok()),
        };
        let mut launcher = Self::with(config, run, machine);
        // Which also sweeps its folder. Without the helper beside the app (`cargo build -p
        // trunkr` alone does not build it) ssh runs plainly. The helper is asked for at each SSH
        // pane's spawn: at the start, the holders' copy of it may still be on its way, and the
        // first window must not wait for it (#844).
        launcher.relay = data_dir.and_then(SshRelay::start);
        // A stored password: askpass and its `ssh -V` probe start now, so the verdict is in by the
        // first SSH pane.
        let profiles = config.get("sshProfiles").and_then(Value::as_array);
        let stored =
            |p: &Value| p.get("passwordEnc").and_then(Value::as_str).is_some_and(|e| !e.is_empty());
        if profiles.is_some_and(|ps| ps.iter().any(stored)) {
            launcher.askpass();
        }
        launcher
    }

    /// For the window tests: every shell found on `PATH` is one that is not there, so a pane with a
    /// shell of its own (or, on Windows, the system one) cannot start.
    #[cfg(test)]
    pub(crate) fn without_shells(config: &Config) -> Launcher {
        let mut launcher = Launcher::new(config, None, None);
        let nowhere = std::env::temp_dir().join("no-such-dir-424");
        let which: Which = Box::new(move |cmd: &str| Some(nowhere.join(cmd)));
        launcher.which = CachedWhich::new(which);
        launcher
    }

    fn with(config: &Config, run: Option<String>, machine: Machine) -> Launcher {
        let tools = machine.tools.zip(machine.askpass_dir.clone());
        let open = machine.decrypt.clone();
        let mut launcher = Launcher {
            shell: ShellKind::System,
            start_command: None,
            run,
            pulse: Pulse::default(),
            queues: machine.queues,
            home: machine.home,
            home_env: machine.home_env,
            which: CachedWhich::new(machine.which),
            system: machine.system,
            decrypt: machine.decrypt,
            accounts: every_account(config),
            defaults: Vec::new(),
            picks: Vec::new(),
            automatic: false,
            home_settings: false,
            askpass_dir: machine.askpass_dir,
            askpass: OnceCell::new(),
            route: machine.route,
            heal_accounts: machine.heal_accounts,
            relay: None,
            helper: Box::new(installed_helper),
            opencode: machine.opencode,
            opencode_ready: OnceCell::new(),
            tools: tools.map(|(plugin, socks)| AgentTools::new(plugin, socks, open)),
            confirmed: Vec::new(),
            agents: Vec::new(),
            agent_modes: Map::new(),
            agent_chat: false,
            library: machine.library,
            skills: Vec::new(),
            plugins: Vec::new(),
            holders: None,
            runs_on: RunsOn::default(),
        };
        launcher.reload(config);
        launcher
    }

    /// The settings as `config` has them now (Settings changed one, or a sync did): the panes
    /// opened from here on start with them; the open ones keep what they started with.
    pub fn reload(&mut self, config: &Config) {
        let settings = config.get("settings");
        let setting = |key: &str| settings.and_then(|s| s.get(key));
        self.shell = setting("shell")
            .and_then(Value::as_str)
            .and_then(ShellKind::parse)
            .unwrap_or(ShellKind::System);
        self.start_command = self
            .run
            .clone()
            .or_else(|| setting("startCommand").and_then(Value::as_str).map(Into::into));
        let pulse = setting("pulse").and_then(|p| p.get("enabled")).and_then(Value::as_bool);
        self.pulse = Pulse { enabled: pulse.unwrap_or(false) };
        self.agent_modes =
            setting("agentModes").and_then(Value::as_object).cloned().unwrap_or_default();
        self.agent_chat = setting(AGENT_CHAT).and_then(Value::as_bool).unwrap_or(false);
        // Settings' switch for the agent tools (#472), on unless switched off.
        if let Some(tools) = &self.tools {
            tools.set_on(setting("agentTools").and_then(Value::as_bool).unwrap_or(true));
            // The MCP library's servers (#629): the agents started from here on get these.
            let library = Flags::this_build().mcp_library;
            tools.set_library(if library { mcp_library::servers(settings) } else { Vec::new() });
        }
        // The library's skills and plugins (#637): no disk here, the autosave reloads often.
        self.skills = library_items::installed(settings, Kind::Skill);
        self.plugins = library_items::installed(settings, Kind::Plugin);
        // One that came, by Settings or a sync, cannot wait for the next start.
        let accounts = every_account(config);
        if accounts != self.accounts {
            (self.heal_accounts)(config);
            self.accounts = accounts;
        }
        let default = |agent| Some((agent, default_of(config, agent)?));
        self.defaults = agents_with_accounts().filter_map(default).collect();
        self.automatic = picks_itself(config, "claude");
        let login = |a: &Value| a.get("kind").and_then(Value::as_str) == Some("login");
        // Only with a login account: without one nobody asks, and the disk stays untouched.
        self.home_settings =
            self.accounts.iter().any(login) && home_has_project_settings(&self.home);
    }

    /// This instance's prompt-queue root, where each pane's agent leaves its start report and
    /// finds its queued prompts. `None` without a data folder (the gpui tests): nothing to read
    /// or delete.
    pub fn queue_root(&self) -> Option<PathBuf> {
        self.queues.as_ref().map(|(home, key)| queue_root(home, key))
    }

    /// Queues in a test's own folder, never the user's own.
    #[cfg(test)]
    pub fn set_queues(&mut self, home: PathBuf, key: &str) {
        self.queues = Some((home, key.to_owned()));
    }

    /// The picks of a pane that is made new (a new tab, the first panes): Claude Code's default
    /// account, nothing else of its own. A split takes its pane's picks instead
    /// ([`PaneLaunch::split`]), and a restored pane its leaf's.
    pub fn fresh(&self) -> PaneLaunch {
        PaneLaunch { account: self.default_account("claude"), ..PaneLaunch::default() }
    }

    /// New panes of `agent` get the account `pick`, whatever is set; `None`: the app picks none, or
    /// does not know yet which.
    pub fn set_pick(&mut self, agent: &'static str, pick: Option<Option<String>>) {
        self.picks.retain(|(of, _)| *of != agent);
        let there = |id: &Option<String>| id.as_deref().is_none_or(|id| self.account(id).is_some());
        let pick = pick.filter(there);
        self.picks.extend(pick.map(|id| (agent, id)));
    }

    /// The account a new pane of `agent` gets; `None` is System.
    pub fn default_account(&self, agent: &str) -> Option<String> {
        if let Some((_, pick)) = self.picks.iter().find(|(of, _)| *of == agent) {
            return pick.clone();
        }
        self.defaults.iter().find(|(of, _)| *of == agent).map(|(_, id)| id.clone())
    }

    /// The name of the account new panes of Claude Code get, or the agent's own login's without one (or with a
    /// deleted one).
    pub fn default_account_name(&self) -> &str {
        if self.automatic {
            return AUTOMATIC;
        }
        let id = self.defaults.iter().find(|(of, _)| *of == "claude").map(|(_, id)| id);
        id.and_then(|id| self.account_name(id)).unwrap_or(OWN_LOGIN)
    }

    /// `agent`'s accounts as (id, name), in the config's order.
    pub fn accounts(&self, agent: &str) -> Vec<(String, String)> {
        let text = |a: &Value, key: &str| a.get(key).and_then(Value::as_str).map(String::from);
        let own = self.accounts.iter().filter(|a| agent_of(a) == agent);
        own.filter_map(|a| Some((text(a, "id")?, text(a, "name")?))).collect()
    }

    /// The agent account `id` is for; `None` for an id that names no account.
    pub fn account_agent(&self, id: &str) -> Option<&str> {
        self.account(id).map(agent_of)
    }

    /// The name of account `id`; `None` for an id that names no account (deleted, or from another
    /// device), which runs as System.
    pub fn account_name(&self, id: &str) -> Option<&str> {
        self.account(id)?.get("name")?.as_str()
    }

    /// The folder the Codex of a pane on account `id` keeps its conversations in.
    pub fn codex_home(&self, id: Option<&str>) -> Option<PathBuf> {
        let homes = self.home.join(home_name());
        codex::home_of(id.and_then(|id| self.account(id)), &homes, &self.system.codex)
    }

    /// The folder `agent` keeps its conversations in under account `id`; `None`: that is no
    /// folder's name.
    pub fn side(&self, agent: Agent, id: Option<&str>) -> Option<Side> {
        let homes = self.home.join(home_name());
        Side::of(agent, id.and_then(|id| self.account(id)), &homes, &self.system)
    }

    /// Where the agents keep what hangs on a folder's name, in every account of `config`.
    pub fn kept(&self, config: &Config) -> Kept {
        Kept::of(config, &self.home.join(home_name()), &self.system)
    }

    /// What there is to know of `agent`'s accounts in `config` when one of them is full; `provider`:
    /// who refused, if anybody says. What it returns touches the disk: never on the UI's thread.
    pub fn candidates(
        &self,
        config: Config,
        agent: Agent,
        provider: Option<String>,
    ) -> impl FnOnce() -> Vec<Candidate> + Send + use<> {
        let (homes, system) = (self.home.join(home_name()), self.system.clone());
        move || candidates(&config, agent.name(), provider.as_deref(), &homes, &system)
    }

    /// What account `id` needs on the disk before a pane starts on it. An error says why none can.
    pub fn prepare_account(&self, id: Option<&str>) -> Result<Option<Prepare>, String> {
        let account = match id {
            Some(id) => Some(self.account(id).ok_or("The account was removed")?),
            None => None,
        };
        let homes = self.home.join(home_name());
        let decrypt = |enc: &str| (self.decrypt)(enc).map(|key| key.as_str().to_owned());
        account_env(account, &homes, &self.system, decrypt)?;
        Ok(Prepare::of(account, &homes, &self.system))
    }

    /// What of the environment makes a new `agent` here run under its account: for one that runs in
    /// no pane. An error says why it cannot.
    pub fn account_vars(&self, agent: &str) -> Result<Vars, String> {
        let id = self.default_account(agent);
        self.vars_of(id.as_deref().and_then(|id| self.account(id)))
    }

    /// The same for the agent's account `id` (`None`: its own login), and what that needs on the
    /// disk first. An error for one that has no login: it goes by a key.
    pub fn login_vars(&self, id: Option<&str>) -> Result<(Vars, Option<Prepare>), String> {
        let prepare = self.prepare_account(id)?;
        let account = id.and_then(|id| self.account(id));
        if account.and_then(|a| a.get("kind")).and_then(Value::as_str) == Some("api-key") {
            return Err("This account uses an API key. Change it in Settings".into());
        }
        Ok((self.vars_of(account)?, prepare))
    }

    fn vars_of(&self, account: Option<&Value>) -> Result<Vars, String> {
        let homes = self.home.join(home_name());
        let decrypt = |enc: &str| (self.decrypt)(enc).map(|key| key.as_str().to_owned());
        let own = account_env(account, &homes, &self.system, decrypt)?;
        let mut env = Vars::new();
        self.scrub(&mut env, &own);
        env.extend(own);
        Ok(env)
    }

    /// The agents' folders in a test's own home, never the user's.
    #[cfg(test)]
    pub fn set_home(&mut self, home: PathBuf) {
        self.system = SystemHomes::of(&home, &[], |_| None);
        self.home = home;
    }

    /// The commands confirmed on this device ([`crate::config::Confirmed`], fingerprints): the
    /// panes started from here on type them.
    pub fn set_confirmed(&mut self, confirmed: &[String]) {
        self.confirmed = confirmed.to_vec();
    }

    /// The agents a look found ([`crate::agents::Agents`]), whose commands the panes type.
    pub fn set_agents(&mut self, agents: &[(&'static AgentDef, &'static str)]) {
        self.agents = agents.to_vec();
    }

    /// A pane that starts the agent `def` in `cwd`, under `account` where it can have several
    /// (`None`: the one it uses by itself). It types the command's bare name, so the shell's own
    /// `PATH` decides, as if the user had typed it. In the mode the settings name; its line then
    /// waits until it is confirmed on this device ([`Launcher::held`]), a bare one does not.
    pub fn agent_launch(&self, def: &AgentDef, account: Option<&str>, cwd: &Path) -> PaneLaunch {
        let found = self.agents.iter().find(|(agent, _)| agent.id == def.id);
        let command = found.map_or(def.commands[0], |(_, command)| command);
        let mode = self.agent_modes.get(def.id).and_then(Value::as_str);
        PaneLaunch {
            start_command: Some(start_line_as_set(def, command, mode)),
            cwd: Some(cwd.to_path_buf()),
            account: account.filter(|_| def.home.is_some()).map(str::to_owned),
            chat: self.agent_chat && trunkr_chat::command::protocol(def).is_some(),
            ..PaneLaunch::default()
        }
    }

    /// [`Self::agent_launch`] in the folder `at` of a server, by the login the agent has there.
    /// `command`: which of its commands was found there, its first without an answer.
    pub fn server_agent_launch(
        &self,
        def: &AgentDef,
        command: Option<&str>,
        at: &ServerPlace,
    ) -> PaneLaunch {
        let mode = self.agent_modes.get(def.id).and_then(Value::as_str);
        let line = start_line_as_set(def, command.unwrap_or(def.commands[0]), mode);
        PaneLaunch { start_command: Some(line), ..PaneLaunch::on_server(at) }
    }

    /// The start command of a pane with its own picks `pane` in a project with `workspace`'s.
    pub fn start_command(&self, pane: &PaneLaunch, workspace: &PaneLaunch) -> Option<String> {
        resolve_start_command(
            pane.start_command.as_deref(),
            workspace.start_command.as_deref(),
            self.start_command.as_deref(),
        )
    }

    /// The command a saved pane with its own picks `pane` runs as its project opens, with
    /// `workspace`'s picks and `sshProfiles` as the config has them: `None` where there is none, or
    /// one this device holds back until the user confirms it.
    pub fn runs_on_open(
        &self,
        pane: &PaneLaunch,
        workspace: &PaneLaunch,
        profiles: &[Value],
    ) -> Option<String> {
        let command = match pane.ssh.as_ref() {
            None => self.start_command(pane, workspace),
            // As [`init_steps`]: its own lines, else the profile's, which a server's folder drops.
            Some(ssh) => pane.start_command.clone().or_else(|| {
                let at = SshRef::from_json(ssh).filter(|_| pane.ssh_folder.is_none())?;
                target_list(profiles, &[]).into_iter().find(|t| t.reference == at)?.init_command
            }),
        };
        command.filter(|command| self.held(Some(command)).is_none())
    }

    /// Whether a pane under account `id` in `folder` gets `~/.claude`'s settings over its
    /// account's own (#298): a login account in the home folder while those settings exist.
    pub fn home_settings_win(&self, id: &str, folder: &Path) -> bool {
        let account = self.account(id).filter(|account| agent_of(account) == "claude");
        self.home_settings && home_settings_win(account, folder, &self.home, cfg!(windows))
    }

    fn account(&self, id: &str) -> Option<&Value> {
        self.accounts.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id))
    }

    /// The mode new panes of `def` start in, where the settings name one, as they call it.
    pub fn mode_label(&self, def: &AgentDef) -> Option<&'static str> {
        let mode = self.agent_modes.get(def.id).and_then(Value::as_str)?;
        if def.home == Some(Home::Claude) {
            let known = MODES.iter().find(|(id, _)| !id.is_empty() && *id == mode);
            return known.map(|(_, label)| *label);
        }
        // Only one that its start line says.
        let mode = Mode::parse(mode).filter(|mode| def.modes.iter().any(|(m, _)| m == mode))?;
        Some(mode.label())
    }

    /// Whether a pane may start with `command` on this device without a question.
    pub fn may_run(&self, command: &str) -> bool {
        self.held(Some(command)).is_none()
    }

    /// `command`, unless it is not confirmed on this device (#500); `--run` is the user's own.
    fn held(&self, command: Option<&str>) -> Option<String> {
        // Compared as typed: the launch trims what it resolves, `--run` is taken as given.
        let run = self.run.as_deref().map(confirmed_commands::fingerprint);
        let runs = |c: &str| {
            run == Some(confirmed_commands::fingerprint(c))
                || confirmed_commands::runs(&self.confirmed, c)
        };
        command.filter(|&c| !runs(c)).map(Into::into)
    }

    /// What a shell of `kind` runs here.
    pub fn shell_spec(&self, kind: ShellKind) -> ShellSpec {
        self.with_shell_env(|env| resolve_shell(kind, env))
    }

    /// How the shell `kind` runs `command` once by itself, and what its environment has besides the
    /// app's own: nothing of a pane's.
    pub fn once(&self, kind: ShellKind, command: &str) -> (Once, Vars) {
        let mut env = pane_env("", Pulse::default(), |_| None);
        for (key, value) in &mut env {
            match key.as_str() {
                // It writes into no terminal.
                "TERM" => *value = Some("dumb".into()),
                "COLORTERM" | trunkr_core::names::PANE_VAR | trunkr_core::names::PANE_ID_VAR => {
                    *value = None
                }
                _ => {}
            }
        }
        env.extend(self.home_env.iter().cloned());
        self.scrub(&mut env, &[]);
        (once(&self.shell_spec(kind), command), env)
    }

    /// Whether the shell `kind` is on this machine.
    pub fn has_shell(&self, kind: ShellKind) -> bool {
        self.with_shell_env(|env| shell_is_here(kind, env, trunkr_term::is_program))
    }

    /// The shells to pick from, `current` being the picked one, as `(kind, name)`.
    pub fn shells(&self, current: Option<&str>) -> Vec<(String, String)> {
        shells_offered(current, cfg!(windows), |kind| self.has_shell(kind))
    }

    fn with_shell_env<R>(&self, read: impl FnOnce(&ShellEnv) -> R) -> R {
        let shell_env = std::env::var("SHELL").ok();
        let system_root = std::env::var("SystemRoot").ok();
        let prompt = std::env::var("PROMPT").ok();
        let which = |cmd: &str| self.which.get(cmd, Instant::now);
        read(&ShellEnv {
            windows: cfg!(windows),
            shell_env: shell_env.as_deref(),
            system_root: system_root.as_deref(),
            prompt: prompt.as_deref(),
            which: &which,
        })
    }

    /// Pane `id` with its own picks `pane`, outside a workspace.
    #[cfg(test)]
    pub fn launch(&self, id: PaneId, pane: &PaneLaunch) -> Launch {
        self.launch_in(id, pane, &PaneLaunch::default())
    }

    /// Pane `id` with its own picks `pane`, in a workspace with `workspace`'s shell and run-on-open
    /// command: the level between the pane's and the settings'.
    pub fn launch_in(&self, id: PaneId, pane: &PaneLaunch, workspace: &PaneLaunch) -> Launch {
        let kind = spawn_shell_kind(pane.shell.as_deref(), workspace.shell.as_deref(), self.shell);
        let shell = self.shell_spec(kind);
        let pane_id = layout::leaf_id(id);
        let mut env = pane_env(&pane_id, self.pulse, |id| {
            self.queues.as_ref().and_then(|(home, key)| pane_queue_dir(home, key, id))
        });
        env.extend(self.home_env.iter().cloned());
        env.extend(shell.env.into_iter().map(|(key, value)| (key, Some(value))));
        // Windows' environment does not reach WSL's programs: nothing there runs on an account.
        let account_id = pane.account.as_deref().filter(|_| kind != ShellKind::Wsl);
        let account = account_id.and_then(|id| self.account(id));
        let homes = self.home.join(home_name());
        let decrypt = |enc: &str| (self.decrypt)(enc).map(|key| key.as_str().to_owned());
        let (vars, account_error) = match account_env(account, &homes, &self.system, decrypt) {
            Ok(vars) => (vars, None),
            Err(e) => (Vars::new(), Some(e)),
        };
        let prepare =
            Prepare::of(account, &homes, &self.system).filter(|_| account_error.is_none());
        let shared = matches!(prepare, Some(Prepare::OpenCode { .. }));
        if let Some(dir) = self.opencode_dir(shared) {
            env.push((opencode::CONFIG_DIR_VAR.into(), Some(dir.to_string_lossy().into_owned())));
        }
        let inherited = |key: &str| std::env::var(key).ok();
        // What of the Library its project gets.
        let project = &workspace.project;
        let tools = self.tools.as_ref().filter(|t| t.serves_for(project));
        env.extend(tools_env(tools, id, project, &self.library_dirs(project), inherited));
        let claude = vars.iter().find(|(key, _)| key == "CLAUDE_CONFIG_DIR");
        let claude = claude.and_then(|(_, dir)| dir.as_deref()).map(Path::new);
        env.extend(fullscreen_env(claude.unwrap_or(&self.system.claude), inherited));
        let ready = prepare.map(|prepare| {
            let mut without = env.clone();
            self.scrub(&mut without, &[]);
            Ready { prepare, without }
        });
        self.scrub(&mut env, &vars);
        env.extend(vars);
        let command = self.start_command(pane, workspace);
        // Without its account it types nothing anyway.
        let held = self.held(command.as_deref()).filter(|_| account_error.is_none());
        let lines = if account_error.is_some() || held.is_some() {
            Vec::new()
        } else {
            start_command_lines(command.as_deref())
        };
        Launch {
            spec: SpawnSpec {
                program: shell.file,
                args: shell.args,
                cwd: resolve_spawn_cwd(pane.cwd.as_deref(), is_there, &self.home),
                env,
            },
            lines,
            account_error,
            ready,
            guards: None,
            ssh_label: None,
            held,
            keep: self.keep(id, account_id),
            start: PaneStart::default(),
            after: None,
            far: far(pane),
        }
    }

    /// Pane `id`'s holder to be, when its program is to outlive the app.
    fn keep(&self, id: PaneId, account: Option<&str>) -> Option<Keep> {
        let holders = self.holders.clone()?;
        Some(Keep { holders, leaf: layout::leaf_id(id), account: account.map(Into::into) })
    }

    /// The session's terminals that run on from before and that this run, without holders of its
    /// own, cannot show: while one does, its pane does not start.
    pub fn leave_running(&mut self, runs_on: RunsOn) {
        self.runs_on = runs_on;
    }

    /// The data folder's holders (#765): from now on every pane's program runs in one, and the
    /// agent tools listen where a shell that ran on through a restart calls them.
    pub fn keep_terminals(&mut self, holders: Option<Arc<Holders>>) {
        let name = holders.as_ref().and_then(|holders| holders.tools_name());
        if let (Some(tools), Some(holders), Some(name)) = (&mut self.tools, &holders, name) {
            let folder = holders.tools_folder(tools.sock_dir(), &name);
            tools.listen_at(name, folder);
        }
        self.holders = holders;
    }

    /// The panes' agents reach the Library's servers with these sign-ins; set as the holders are,
    /// before the first pane.
    pub fn sign_in_with(&mut self, sign_ins: Arc<SignIns>) {
        if let Some(tools) = &mut self.tools {
            tools.sign_in_with(sign_ins);
        }
    }

    /// Pane `id`'s agent tools from before the restart (#765), its shell having run on in its
    /// holder; `workspace`: its workspace's picks, as at a launch.
    pub fn restore_tools(&self, id: PaneId, workspace: &PaneLaunch, kept: &KeptTools) -> bool {
        let (tools, project) = (self.tools.as_ref(), &workspace.project);
        tools.is_some_and(|t| t.restore(id, project, &kept.address, &kept.token, kept.root))
    }

    /// The data folder's holders, when pane programs run in them.
    pub fn holders(&self) -> Option<&Arc<Holders>> {
        self.holders.as_ref()
    }

    /// What the app inherited of the account of a pane it was started in goes, but for what the
    /// pane's own account sets (`given`).
    fn scrub(&self, env: &mut Vars, given: &[(String, Option<String>)]) {
        let set = |key: &str| given.iter().any(|(k, _)| k == key);
        env.extend(self.system.scrub.iter().filter(|(key, _)| !set(key)).cloned());
    }

    /// The plugin folders of the library's skills and plugins a pane of `project` starting now
    /// names (#637): only the ones there (a folder an install has not put in place yet would be
    /// named for nothing). A project that does not get all the skills has a folder of its own for
    /// the ones it gets.
    fn library_dirs(&self, project: &[String]) -> Vec<PathBuf> {
        let Some(data) = &self.library else { return Vec::new() };
        let gets = |i: &&Installed| i.scope.in_project(project) && i.scope.for_agent("claude");
        let [skills, plugins] = [&self.skills, &self.plugins]
            .map(|list| list.iter().filter(gets).cloned().collect::<Vec<Installed>>());
        let skills = crate::library_items::skills_folder(data, self.skills.len(), &skills);
        let plugins = plugins.iter().map(|p| p.folder(data)).filter(|dir| dir.is_dir());
        skills.into_iter().chain(plugins).collect()
    }

    /// The OpenCode plugin's folder for a pane starting now: with Pulse on, or on an account
    /// (`account`), whose folder the plugin keeps from the shells OpenCode starts; and once the
    /// plugin is in place (a folder that cannot be written is not named: OpenCode would find no
    /// plugin).
    fn opencode_dir(&self, account: bool) -> Option<&Path> {
        let dir = self.opencode.as_deref().filter(|_| self.pulse.enabled || account)?;
        let ready = self.opencode_ready.get_or_init(|| {
            opencode::install(dir)
                .inspect_err(|e| log::warn!("pulse: the OpenCode plugin was not put in place: {e}"))
                .is_ok()
        });
        ready.then_some(dir)
    }

    /// Pane `id` as [`Launcher::launch_in`] starts it, or with the system ssh when it has an SSH
    /// target; `Err` says why it does not start: that target does not connect (it never falls back
    /// to a shell), or its folder is not there (it never falls back to the home folder). One on
    /// another computer is not looked at here, on the UI's thread, but as it starts
    /// ([`Launch::far`]).
    /// `profiles`: `sshProfiles` as the config has them now.
    pub fn launch_pane(
        &self,
        id: PaneId,
        pane: &PaneLaunch,
        workspace: &PaneLaunch,
        profiles: &[Value],
    ) -> Result<Launch, String> {
        if self.runs_on.runs(&layout::leaf_id(id)) {
            return Err(MAY_RUN.into());
        }
        let named = pane.cwd.as_deref().filter(|cwd| !cwd.as_os_str().is_empty());
        match &pane.ssh {
            Some(ssh) => self.launch_ssh(id, pane, ssh, workspace.note.as_ref(), profiles),
            None if named.is_some_and(|cwd| !is_there(cwd)) => Err(NOT_HERE.into()),
            None => Ok(self.launch_in(id, pane, workspace)),
        }
    }

    fn launch_ssh(
        &self,
        id: PaneId,
        pane: &PaneLaunch,
        ssh: &Value,
        note: Option<&There>,
        profiles: &[Value],
    ) -> Result<Launch, String> {
        let reference = SshRef::from_json(ssh).ok_or_else(|| ref_refusal(ssh))?;
        self.key_folder_of(&reference, profiles)?;
        let folder = pane.ssh_folder.as_deref();
        if let Some(why) = folder.and_then(|folder| folder_refusal(&reference, folder)) {
            return Err(why.into());
        }
        // The pane's own lines replace the profile's ([`init_steps`]).
        let own = pane.start_command.as_deref();
        // In a server's folder Claude Code reports its state and hears the project note through a
        // settings file there. It is no part of the pane's command: that one is what the user
        // confirms and edits.
        let tells = match self.pulse.enabled {
            true => Some(Tells::StateAndNote),
            false => note.filter(|note| note.is_some()).map(|_| Tells::Note),
        };
        let tells = folder.and(own).zip(tells).and_then(|(own, tells)| {
            let typed = remote_hooks::with_settings(own, tells)?;
            Some((typed, tells.file(), remote_hooks::settings_json(tells)))
        });
        let claude = tells
            .as_ref()
            .map(|(_, file, settings)| ForClaude { settings: (file, settings.as_str()), note });
        let place = folder.map(|folder| InFolder { folder, claude });
        let key_exists = |file: &str| identity_file_on_disk(file, &self.home, Path::exists);
        let session = pane.ssh_session.as_deref();
        let spawn = resolve_spawn(&reference, profiles, session, place.as_ref(), &key_exists)
            .ok_or_else(|| spawn_refusal(&reference, profiles))?;
        let program = self
            .which
            .get("ssh", Instant::now)
            .ok_or_else(|| "ssh client not found on this system".to_owned())?;
        let pane_id = layout::leaf_id(id);
        let mut env = pane_env(&pane_id, self.pulse, |id| {
            self.queues.as_ref().and_then(|(home, key)| pane_queue_dir(home, key, id))
        });
        env.extend(self.home_env.iter().cloned());
        // No account: a decrypted API key must not reach the ssh client's environment.
        self.scrub(&mut env, &[]);
        let decrypt = self.decrypt.clone();
        // One look for the whole spawn (#852): its stored password's answer and its relay run the
        // same helper, and a holders' copy that cannot run here is tried once for this pane.
        let helper = (self.helper)();
        // No wait for the `ssh -V` verdict here (the UI thread): the startup waits for it once
        // ([`Launcher::settle_askpass`]); until it is in, the screen reader answers.
        let lease = self.askpass().and_then(|askpass| {
            askpass.lease(
                &program,
                &spawn.args,
                helper.as_deref(),
                spawn.password_enc.as_deref(),
                spawn.identity_file.as_deref(),
                move |enc| decrypt(enc),
            )
        });
        if let Some(lease) = &lease {
            env.extend(lease.env.iter().map(|(k, v)| ((*k).to_owned(), Some(v.clone()))));
            env.extend(lease.remove.iter().map(|k| ((*k).to_owned(), None)));
            // The lease ends with the pane ([`Launcher::ssh_ended`]).
            if let Some(askpass) = self.askpass.get() {
                askpass.attach(&lease.token, id);
            }
        }
        // Without askpass the screen reader answers, never through a jump host: the hop prompts
        // on this same terminal, and its prompt looks like ours. The profile's own is known now;
        // one the user's ssh_config adds only `ssh -G` tells, so the route decides at the prompt.
        let password = match (&spawn.password_enc, &lease) {
            (Some(enc), None) if !spawn.proxy_jump => (self.decrypt)(enc).map(|password| {
                let route = Route::default();
                (self.route)(&route, &program, &spawn.args);
                // The key as ssh names it in its passphrase question. One with a `%h` or `%r`
                // stays unresolved: its passphrase is the user's to type.
                let env = path_env(&self.home);
                let key = spawn.identity_file.as_deref();
                let key = key.and_then(|k| normalize_ssh_path(k, &env, Tokens::default()));
                (password, route, key)
            }),
            _ => None,
        };
        // The one that would run.
        let used =
            if start_command_lines(own).is_empty() { spawn.init_command.as_deref() } else { own };
        let held = self.held(used);
        let steps = |own| match held {
            Some(_) => Vec::new(),
            None => init_steps(spawn.init_command.as_deref(), own),
        };
        let typed = tells.as_ref().map(|(typed, ..)| typed.as_str());
        let guards = SshGuards::new(password, steps(typed.or(own)), 0).or_plain(steps(own));
        // Last, so askpass and the route saw the ssh itself: behind the relay, the pty runs the
        // helper, which runs this ssh.
        let wrapped = match (&self.relay, &helper) {
            (Some(relay), Some(helper)) => relay.wrap(id, helper, &program, &spawn.args),
            _ => None,
        };
        let (program, args) = wrapped.unwrap_or((program, spawn.args));
        Ok(Launch {
            spec: SpawnSpec {
                program,
                args,
                cwd: resolve_spawn_cwd(pane.cwd.as_deref(), is_there, &self.home),
                env,
            },
            lines: Vec::new(),
            account_error: None,
            ready: None,
            guards: Some(guards),
            ssh_label: self.ssh_label(pane, profiles),
            held,
            keep: self.keep(id, None),
            start: PaneStart::default(),
            after: None,
            far: far(pane),
        })
    }

    /// The name an SSH pane's header shows, also when it does not connect; `None` for a pane
    /// without a target.
    pub fn ssh_label(&self, pane: &PaneLaunch, profiles: &[Value]) -> Option<String> {
        let target = pane.ssh.as_ref()?;
        Some(match SshRef::from_json(target) {
            Some(reference) => label(&reference, &target_list(profiles, &config_hosts(&self.home))),
            None => "ssh".into(),
        })
    }

    /// Askpass, started on first use; `None` without a folder for it.
    fn askpass(&self) -> Option<&Arc<Askpass>> {
        let dir = self.askpass_dir.as_ref()?;
        Some(self.askpass.get_or_init(|| {
            let env = path_env(&self.home);
            if app_helper().is_none() {
                // `cargo build -p trunkr` alone does not build it (it is trunkr_askpass's).
                log::warn!("no trunkr-askpass beside the app: stored SSH passwords are typed");
            }
            // Each lease names its spawn's helper: this may run at the start (#844).
            let askpass = Askpass::start(dir, env, Arc::new(probe_ssh_version));
            if let Some(ssh) = self.which.get("ssh", Instant::now) {
                askpass.warm(&ssh);
            }
            Arc::new(askpass)
        }))
    }

    /// The panes of a restored session start right after the `ssh -V` probe did, before any
    /// window is open: give it a moment rather than answer them by reading the screen. Only when
    /// one of `panes` is an SSH pane with a stored password, and askpass has started.
    pub fn settle_askpass<'a>(
        &self,
        panes: impl IntoIterator<Item = &'a PaneLaunch>,
        profiles: &[Value],
    ) {
        if !panes.into_iter().any(|pane| has_stored_password(pane, profiles)) {
            return;
        }
        if let (Some(askpass), Some(ssh)) =
            (self.askpass.get(), self.which.get("ssh", Instant::now))
        {
            askpass.wait_warm(&ssh, PROBE_WAIT);
        }
    }

    /// Pane `id`'s program (its shell, its ssh, or its agent) started as process `pid`: its
    /// askpass lease and its agent tools' token answer only that process and what it starts (#503).
    pub fn bind_pane(&self, id: PaneId, pid: u32) {
        if let Some(askpass) = self.askpass.get() {
            askpass.bind_pty(id, pid);
        }
        if let Some(tools) = &self.tools {
            tools.bind(id, pid);
        }
    }

    /// Pane `id`'s shell has ended, or never started: its askpass lease goes with it, and its
    /// relay's capture. What that said ([`SshRelay::finish`]); `None`: the screen decides.
    pub fn ssh_ended(&self, id: PaneId) -> Option<Option<ExitReason>> {
        if let Some(askpass) = self.askpass.get() {
            askpass.drop_pty(id);
        }
        // Called for every pane that goes, a local one too: its agent tools' token goes with it.
        if let Some(tools) = &self.tools {
            tools.drop_pane(id);
        }
        self.relay.as_ref()?.finish(id)
    }
}

impl Launcher {
    /// What the panes' agents ask for (flag `AGENT_TOOLS`), for the main window; once.
    pub fn take_tool_requests(&mut self) -> Option<async_channel::Receiver<ToolRequest>> {
        self.tools.as_mut()?.take_requests()
    }

    /// How the library's servers start in the panes, for their rows in the Library.
    pub fn server_starts(&self) -> Option<async_channel::Receiver<ServerStart>> {
        self.tools.as_ref().map(AgentTools::server_starts)
    }

    /// The shell a pane with `pane`'s picks, in a workspace with `workspace`'s, runs.
    pub fn shell_kind(&self, pane: &PaneLaunch, workspace: &PaneLaunch) -> ShellKind {
        spawn_shell_kind(pane.shell.as_deref(), workspace.shell.as_deref(), self.shell)
    }

    /// What the shell `kind` runs here goes by: "Windows PowerShell" for the system's own. One
    /// that is not here by its own name, saying so.
    pub fn shell_name(&self, kind: ShellKind) -> String {
        if !self.has_shell(kind) {
            let name = shell_label(kind.as_str(), cfg!(windows));
            return missing_shell(name.split(" (").next().unwrap_or_default());
        }
        let file = self.shell_spec(kind).file;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        let name = shell_label(&stem, cfg!(windows));
        name.split(" (").next().unwrap_or_default().to_owned()
    }

    /// Pane `id`'s question is answered: its agent may ask again.
    pub fn tool_answered(&self, id: PaneId) {
        if let Some(tools) = &self.tools {
            tools.answered(id);
        }
    }

    pub fn agent_tools(&self) -> Option<&AgentTools> {
        self.tools.as_ref()
    }
}

/// A local pane's agent tools: its plugin folder after the user's own in `CLAUDE_CODE_PLUGIN_DIRS`,
/// OpenCode's way to the servers, and its token (`inherited`: the app's own environment). `tools`:
/// `None` when a pane starting now gets none (the tools switched off and no library server);
/// `project`: the pane's project, by all its ids, which decides what of the library it gets. A pane
/// that gets none (flag off, no helper, no listener) still loses what it inherited from the
/// Trunkr this app was started from: that one's plugin, server and token. `library`: the
/// plugin folders of the library's skills and plugins (#637), named whether tools come or not.
fn tools_env(
    tools: Option<&AgentTools>,
    id: PaneId,
    project: &[String],
    library: &[PathBuf],
    inherited: impl Fn(&str) -> Option<String>,
) -> Vec<(String, Option<String>)> {
    let given = tools.and_then(|tools| {
        // The token first: it starts the listener, which puts the plugin in place.
        let vars = tools.pane_env(id, project)?;
        let plugin = tools.plugin_for(project)?;
        let opencode = tools.library_for(project, "opencode");
        Some(Given { plugin, vars, own: tools.is_on(), opencode })
    });
    given_env(given, library, inherited)
}

/// What a pane's agents are given: the plugin's folder, the pane's way to the app (`vars`),
/// whether Trunkr's own tools are on, and the MCP library's servers (#629) OpenCode gets in the
/// pane's project. Claude Code's are in the plugin's folder.
struct Given {
    plugin: PathBuf,
    vars: [(&'static str, String); 3],
    own: bool,
    opencode: Vec<mcp_library::Server>,
}

/// [`tools_env`] for what the pane is `given` (`None`: nothing) and the `library`'s folders.
fn given_env(
    given: Option<Given>,
    library: &[PathBuf],
    inherited: impl Fn(&str) -> Option<String>,
) -> Vec<(String, Option<String>)> {
    use trunkr_core::agent_tools::{opencode_content_of, plugin_dirs_of};
    let mut env = Vec::new();
    let dirs = inherited(PLUGIN_DIRS_VAR);
    let tools = given.as_ref().map(|g| g.plugin.as_path());
    let ours: Vec<&Path> = tools.into_iter().chain(library.iter().map(PathBuf::as_path)).collect();
    if let Some(dirs) = plugin_dirs_of(dirs.as_deref(), &ours, cfg!(windows)) {
        env.push((PLUGIN_DIRS_VAR.to_owned(), dirs));
    }
    // OpenCode's servers: Trunkr's own while it is on, and the MCP library's (#629).
    let config = given.as_ref().and_then(|g| {
        let (_, helper) = g.vars.iter().find(|(k, _)| *k == HELPER_VAR)?;
        mcp_library::opencode_config(helper, g.own, &g.opencode)
    });
    let content = inherited(OPENCODE_CONTENT_VAR);
    if let Some(content) = opencode_content_of(content.as_deref(), config) {
        env.push((OPENCODE_CONTENT_VAR.to_owned(), content));
    }
    let vars = given.map(|given| given.vars.to_vec()).unwrap_or_default();
    // Of the former names none, tools or not: the helper would take the parent's app by them.
    let gone = TOOL_VARS.iter().filter(|var| !vars.iter().any(|(k, _)| k == *var));
    env.extend(gone.map(|k| ((*k).to_owned(), None)));
    env.extend(vars.into_iter().map(|(k, v)| (k.to_owned(), Some(v))));
    env
}

/// Whether `pane` is an SSH pane on a profile with a stored password.
fn has_stored_password(pane: &PaneLaunch, profiles: &[Value]) -> bool {
    let Some(SshRef::Profile { id }) = pane.ssh.as_ref().and_then(SshRef::from_json) else {
        return false;
    };
    profiles.iter().any(|p| {
        p.get("id").and_then(Value::as_str) == Some(id.as_str())
            && p.get("passwordEnc").and_then(Value::as_str).is_some_and(|e| !e.is_empty())
    })
}

/// The paths `ssh -G` prints, read as this machine spells them.
fn path_env(home: &Path) -> PathEnv {
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok();
    PathEnv {
        windows: cfg!(windows),
        home: home.to_string_lossy().into_owned(),
        program_data: std::env::var("ProgramData").ok(),
        username: user.filter(|u| !u.is_empty()),
    }
}

/// An SSH pane's route, from its `ssh -G` on a thread of its own: it ends long before ssh gets
/// to a password prompt. No answer (it failed, or no thread) leaves the route unknown: typed by
/// the user.
fn check_route(route: &Route, ssh: &Path, args: &[String]) {
    let (route, ssh, args) = (route.clone(), ssh.to_path_buf(), args.to_vec());
    let home = home_dir().unwrap_or_default();
    let spawned = std::thread::Builder::new().name("ssh-route".into()).spawn(move || {
        if let Some(cfg) = trunkr_askpass::ssh_g(&ssh, &args, &path_env(&home)) {
            route.set_direct(!cfg.has_hop());
        }
    });
    if let Err(e) = spawned {
        log::warn!("no thread for ssh -G ({e}): the stored password is typed by hand");
    }
}

/// How long the startup waits for the `ssh -V` verdict, at most; an SFTP connect too, off the UI
/// thread.
const PROBE_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

/// How the SFTP window opens a host (#21): the ssh to run, its arguments and environment, and
/// what its asking askpass lease is taken with ([`crate::ssh_exec::lease_or_no_questions`], off the
/// UI thread).
pub struct SftpStart {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, Option<String>)>,
    pub label: String,
    asking: Option<Asking>,
}

struct Asking {
    askpass: Arc<Askpass>,
    password_enc: Option<String>,
    identity_file: Option<String>,
    decrypt: Decrypt,
    prompter: trunkr_askpass::Prompter,
}

/// An SFTP connection's askpass lease: released when dropped, so a connect given up halfway (Back,
/// Local, another host) lets it go as soon as its ssh has ended.
pub struct SftpLease {
    askpass: Arc<Askpass>,
    token: String,
}

impl SftpLease {
    /// Its ssh started as process `pid`: only that one and what it starts are answered (#503).
    pub fn bind(&self, pid: u32) {
        self.askpass.bind(&self.token, pid);
    }
}

impl Drop for SftpLease {
    fn drop(&mut self) {
        self.askpass.cancel(&self.token);
    }
}

impl SftpStart {
    /// One for which there is no lease to be had.
    #[cfg(test)]
    pub fn unanswered(args: &[&str]) -> SftpStart {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        let (program, env, label) = ("ssh".into(), Vec::new(), "h".into());
        SftpStart { program, args, env, label, asking: None }
    }

    /// Takes the askpass lease (none where askpass does not work here) and puts its variables
    /// into [`SftpStart::env`]. Waits for the `ssh -V` verdict up to [`PROBE_WAIT`]: call it on
    /// the thread that runs the ssh, never the UI thread. Only
    /// [`crate::ssh_exec::lease_or_no_questions`] calls it: an ssh without a lease would ask where
    /// nobody sees it.
    pub fn lease(&mut self) -> Option<SftpLease> {
        let Asking { askpass, password_enc, identity_file, decrypt, prompter } =
            self.asking.take()?;
        askpass.wait_warm(&self.program, PROBE_WAIT);
        let lease = askpass.lease_asking(
            &self.program,
            &self.args,
            installed_helper().as_deref(),
            password_enc.as_deref(),
            identity_file.as_deref(),
            move |enc| decrypt(enc),
            prompter,
        )?;
        self.env.extend(lease.env.iter().map(|(k, v)| ((*k).to_owned(), Some(v.clone()))));
        self.env.extend(lease.remove.iter().map(|k| ((*k).to_owned(), None)));
        Some(SftpLease { askpass, token: lease.token })
    }
}

impl Launcher {
    /// The ssh for `reference`'s SFTP connection, or why there is none. Every question ssh asks
    /// goes to `prompter`; without askpass here (no helper, an ssh too old for
    /// `SSH_ASKPASS_REQUIRE`) only a key or the agent can log in.
    pub fn sftp_start(
        &self,
        reference: &SshRef,
        profiles: &[Value],
        prompter: trunkr_askpass::Prompter,
    ) -> Result<SftpStart, String> {
        self.key_folder_of(reference, profiles)?;
        let key_exists = |file: &str| identity_file_on_disk(file, &self.home, Path::exists);
        let spawn = trunkr_sftp::connect::sftp_spawn(reference, profiles, &key_exists)?;
        let secrets = (spawn.password_enc, spawn.identity_file);
        self.asking_start(spawn.args, spawn.label, secrets, prompter)
    }

    /// The ssh for port forward `f` (#387), the way SFTP's is made: no terminal, every question
    /// to `prompter`.
    pub fn forward_start(
        &self,
        f: &trunkr_core::port_forward::PortForward,
        profiles: &[Value],
        prompter: trunkr_askpass::Prompter,
    ) -> Result<SftpStart, String> {
        self.key_folder_of(&f.ssh, profiles)?;
        let key_exists = |file: &str| identity_file_on_disk(file, &self.home, Path::exists);
        let spawn = trunkr_core::port_forward::spawn(f, profiles, &key_exists)?;
        let secrets = (spawn.password_enc, spawn.identity_file);
        self.asking_start(spawn.args, spawn.label, secrets, prompter)
    }

    /// The ssh for an agent's `ssh_run` of `command` on profile `p` (#402), made as a port
    /// forward's is: no terminal, the stored password through askpass, every other question to
    /// `prompter`.
    pub fn ssh_run_start(
        &self,
        p: &Value,
        command: &str,
        prompter: trunkr_askpass::Prompter,
    ) -> Result<SftpStart, String> {
        self.command_start(p, prompter, |keys| {
            trunkr_core::agent_tools::ssh_run_argv(p, command, keys)
        })
    }

    /// The ssh for profile `p`'s one lasting connection (its git, the look at what is there):
    /// `command` is what it runs, `trunkr_core::server_place::sh_command`'s text. Made as
    /// [`Launcher::ssh_run_start`]'s, but it notices a dead line, and an unknown host key is one of
    /// the questions `prompter` gets. Its environment and its lease come from the
    /// [`SftpStart`], off the UI thread.
    pub fn server_start(
        &self,
        p: &Value,
        command: &str,
        prompter: trunkr_askpass::Prompter,
    ) -> Result<SftpStart, String> {
        self.command_start(p, prompter, |keys| trunkr_core::ssh::server_args(p, command, keys))
    }

    /// An ssh on profile `p` with the arguments `args` makes, told which key files are here.
    fn command_start(
        &self,
        p: &Value,
        prompter: trunkr_askpass::Prompter,
        args: impl FnOnce(&dyn Fn(&str) -> bool) -> Result<Vec<String>, String>,
    ) -> Result<SftpStart, String> {
        if let Some(problem) = key_folder_problem(p, &self.home, Path::is_dir) {
            return Err(problem.to_owned());
        }
        let args = args(&|file: &str| identity_file_on_disk(file, &self.home, Path::exists))?;
        let text = |key: &str| p.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        let name = text("name").unwrap_or("ssh").to_owned();
        let secret = |key: &str| text(key).map(str::to_owned);
        self.asking_start(args, name, (secret("passwordEnc"), secret("identityFile")), prompter)
    }

    /// The key file of `reference`'s profile is a folder here (#740): nothing starts, and this is
    /// why.
    fn key_folder_of(&self, reference: &SshRef, profiles: &[Value]) -> Result<(), String> {
        let SshRef::Profile { id } = reference else { return Ok(()) };
        let p = profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()));
        match p.and_then(|p| key_folder_problem(p, &self.home, Path::is_dir)) {
            Some(problem) => Err(problem.to_owned()),
            None => Ok(()),
        }
    }

    /// An ssh without a terminal: `secrets` is the profile's stored password (encrypted) and its
    /// own key, for the asking askpass lease.
    fn asking_start(
        &self,
        args: Vec<String>,
        label: String,
        secrets: (Option<String>, Option<String>),
        prompter: trunkr_askpass::Prompter,
    ) -> Result<SftpStart, String> {
        let program = self
            .which
            .get("ssh", Instant::now)
            .ok_or_else(|| "ssh client not found on this system".to_owned())?;
        let (password_enc, identity_file) = secrets;
        let asking = self.askpass().map(|askpass| Asking {
            askpass: askpass.clone(),
            password_enc,
            identity_file,
            decrypt: self.decrypt.clone(),
            prompter,
        });
        let mut env = Vars::new();
        // No account: a decrypted API key must not reach the ssh client's environment.
        self.scrub(&mut env, &[]);
        Ok(SftpStart { program, args, env, label, asking })
    }
}

/// An SSH pane without a tmux session id gets one (every SSH leaf: the profile decides at the spawn
/// whether it is used), and so does one whose id is none. Returns the new id, for the leaf.
pub fn give_ssh_session(launch: &mut PaneLaunch) -> Option<String> {
    if launch.ssh.is_none() || launch.ssh_session.as_deref().is_some_and(is_valid_session_id) {
        return None;
    }
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let id: String =
        bytes[..8].iter().map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char).collect();
    launch.ssh_session = Some(id.clone());
    Some(id)
}

/// The host aliases of `~/.ssh/config`; none when it is missing or unreadable.
pub fn config_hosts(home: &Path) -> Vec<String> {
    let content = std::fs::read_to_string(home.join(".ssh").join("config")).ok();
    content.map(|c| trunkr_core::ssh::parse_config_hosts(&c)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        Askpass, ExitReason, Far, Gone, Launcher, Machine, PLUGIN_DIR, SshRelay, SystemHomes,
        instance_key, path_env, queue_root, trunkr_home,
    };
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use trunkr_config::repair::{Platform, repair};
    use trunkr_core::agents::find;
    use trunkr_core::names;
    use trunkr_core::own_login::OWN_LOGIN;
    use trunkr_core::projects::Place;
    use trunkr_core::server_place::ServerPlace;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_core::ssh::{ForClaude, InFolder};
    use trunkr_core::workspace_about::There;
    use trunkr_pulse::remote_hooks::Tells;

    fn launcher(config: serde_json::Value, run: Option<&str>) -> Launcher {
        launcher_on(config, run, false)
    }

    /// `l` with `commands` confirmed on this device, as the app hands them in (#864).
    fn confirmed(mut l: Launcher, commands: &[&str]) -> Launcher {
        l.set_confirmed(&commands.iter().map(|c| c.to_string()).collect::<Vec<_>>());
        l
    }

    fn launcher_on(config: serde_json::Value, run: Option<&str>, scrub: bool) -> Launcher {
        launcher_at(config, run, scrub, PathBuf::from("/home-of-user"))
    }

    fn launcher_at(
        config: serde_json::Value,
        run: Option<&str>,
        scrub: bool,
        home: PathBuf,
    ) -> Launcher {
        let config = repair(&config, Platform::current());
        let which = Box::new(|cmd: &str| {
            Some(PathBuf::from(if cfg!(windows) {
                format!("C:\\on-path\\{cmd}.exe")
            } else {
                format!("/on-path/{cmd}")
            }))
        });
        // `scrub`: the app was started in a pane on a Claude account.
        let mut system = SystemHomes::of(&home, &[], |_| None);
        system.scrub.extend(scrub.then(|| ("CLAUDE_CONFIG_DIR".to_owned(), None)));
        let machine = Machine {
            queues: Some((PathBuf::from("/h/.trunkr"), "key".to_owned())),
            home,
            home_env: Vec::new(),
            which,
            system,
            // A stand-in for safeStorage: `enc:<key>` opens, anything else does not.
            decrypt: std::sync::Arc::new(|enc: &str| {
                enc.strip_prefix("enc:").map(|k| zeroize::Zeroizing::new(k.to_owned()))
            }),
            askpass_dir: None,
            // Decided at once, as if `ssh -G` had answered: direct, unless the args name the
            // host the tests' ssh_config puts behind a jump host.
            route: Box::new(|route, _, args| {
                route.set_direct(!args.iter().any(|a| a.ends_with("behind.lan")));
            }),
            heal_accounts: Box::new(|_| {}),
            opencode: None,
            tools: None,
            library: None,
        };
        Launcher::with(&config, run.map(Into::into), machine)
    }

    /// An account that comes is healed at once, by Settings or a sync alike. The ones at the start
    /// are `main`'s, and the autosave's reload every few seconds must cost nothing.
    #[test]
    fn a_reload_heals_the_accounts_only_when_they_changed() {
        let a = json!({"id": "a", "name": "A", "kind": "login"});
        let b = json!({"id": "b", "name": "B", "kind": "login"});
        let healed = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut l = launcher(json!({"claudeAccounts": [a.clone()]}), None);
        let count = healed.clone();
        l.heal_accounts = Box::new(move |_| count.set(count.get() + 1));
        let config = |v: serde_json::Value| repair(&v, Platform::current());

        l.reload(&config(json!({"claudeAccounts": [a.clone()]})));
        assert_eq!(healed.get(), 0, "nothing changed");
        let more = config(json!({"claudeAccounts": [a, b]}));
        l.reload(&more);
        assert_eq!(healed.get(), 1);
        l.reload(&more);
        assert_eq!(healed.get(), 1, "only once");
    }

    fn var<'a>(launch: &'a super::Launch, key: &str) -> Option<&'a str> {
        launch.spec.env.iter().find(|(k, _)| k == key).expect(key).1.as_deref()
    }

    /// #765: with the data folder's holders, a pane's program is to run in one of its own, named
    /// by its leaf; without them, in the app as before.
    #[test]
    fn a_pane_runs_in_a_holder_only_with_the_folders_holders() {
        let mut l = launcher(json!({}), None);
        assert!(l.launch(4, &PaneLaunch::default()).keep.is_none());
        let dir = tempfile::tempdir().unwrap();
        l.keep_terminals(Some(crate::holders::tests::fake(dir.path())));
        let keep = l.launch(4, &PaneLaunch::default()).keep.expect("in a holder");
        assert_eq!(keep.leaf, "pane-4");
    }

    /// WHEN a pane's folder is not there THEN nothing of it starts: its command never runs in the
    /// home folder.
    #[test]
    fn a_pane_without_its_folder_starts_nothing() {
        let l = confirmed(launcher(json!({"settings": {"startCommand": "ls"}}), None), &["ls"]);
        let here = tempfile::tempdir().unwrap();
        let start = |cwd: Option<&Path>| {
            let pane = PaneLaunch { cwd: cwd.map(Into::into), ..PaneLaunch::default() };
            l.launch_pane(1, &pane, &PaneLaunch::default(), &[]).map(|launch| launch.lines)
        };
        assert_eq!(start(Some(&here.path().join("gone"))), Err(super::NOT_HERE.into()));
        for cwd in [Some(here.path()), Some(Path::new("")), None] {
            assert_eq!(start(cwd), Ok(vec!["ls".into()]));
        }
    }

    /// WHEN a pane's folder is on a server THEN the call on the UI's thread does not ask that server
    /// for it, however long it would take to answer: its start does.
    #[test]
    fn a_pane_on_a_server_waits_for_it_only_as_it_starts() {
        let l = confirmed(launcher(json!({"settings": {"startCommand": "ls"}}), None), &["ls"]);
        let folder = Path::new(r"\\192.0.2.1\share\project");
        let pane = PaneLaunch { cwd: Some(folder.into()), ..PaneLaunch::default() };
        let since = std::time::Instant::now();
        let launch = l.launch_pane(1, &pane, &PaneLaunch::default(), &[]).unwrap();
        assert!(since.elapsed().as_secs() < 2, "{:?}", since.elapsed());
        assert_eq!((launch.far.is_some(), launch.spec.cwd.as_path()), (true, folder));

        let here = tempfile::tempdir().unwrap();
        let starts = |cwd: &Path, far: bool, ssh: Option<&str>| {
            let mut launch = l.launch(1, &PaneLaunch::default());
            (launch.far, launch.spec.cwd) = (far.then(Far::default), cwd.into());
            launch.ssh_label = ssh.map(Into::into);
            launch.make_ready().map(|()| launch.spec.cwd)
        };
        let gone = here.path().join("gone");
        assert_eq!(starts(here.path(), true, None), Ok(here.path().into()));
        assert_eq!(starts(&gone, true, None), Err(Gone { goes_back: false }));
        assert_eq!(starts(&gone, false, None), Ok(gone.clone()), "the launcher looked");
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        assert_eq!(starts(&gone, true, Some("box")), Ok(home), "an ssh runs from anywhere");
    }

    /// WHEN the folder on a server is gone THEN the start says whether the pane goes back to where
    /// its tab came from: only from a worktree its agent took it into, to a folder that is there.
    #[test]
    fn a_pane_goes_back_from_a_worktree_that_is_gone_on_a_server() {
        let l = launcher(json!({}), None);
        let here = tempfile::tempdir().unwrap();
        let at = |name: &str| here.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir(at("shop")).unwrap();
        let goes_back = |place: Option<Place>, cwd: String| {
            let mut launch = l.launch(1, &PaneLaunch::default());
            (launch.far, launch.spec.cwd) = (Some(Far::default()), cwd.into());
            launch.comes_from(place.as_ref());
            launch.make_ready().unwrap_err().goes_back
        };
        let from =
            |from: &str| Place { from: Some(at(from)), ..Place::here(&at("shop"), &at("fix")) };
        assert!(goes_back(Some(from("shop")), at("fix")));
        assert!(goes_back(Some(from("shop")), at("fix/src")));
        assert!(!goes_back(Some(from("gone")), at("fix")), "that is gone too");
        assert!(!goes_back(Some(from("shop")), at("docs")), "it was in another one");
        assert!(!goes_back(Some(Place::here(&at("shop"), &at("fix"))), at("fix")), "opened there");
        assert!(!goes_back(None, at("fix")));
    }

    /// WHEN only a folder in the worktree on a server is gone THEN the pane says so and its tab stays in
    /// the worktree, as on this computer.
    #[test]
    fn a_pane_stays_in_a_worktree_that_is_there_on_a_server() {
        let l = launcher(json!({}), None);
        let here = tempfile::tempdir().unwrap();
        let at = |name: &str| here.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir(at("shop")).unwrap();
        std::fs::create_dir(at("fix")).unwrap();
        let place = Place { from: Some(at("shop")), ..Place::here(&at("shop"), &at("fix")) };
        let mut launch = l.launch(1, &PaneLaunch::default());
        (launch.far, launch.spec.cwd) = (Some(Far::default()), at("fix/dist").into());
        launch.comes_from(Some(&place));
        assert_eq!(launch.make_ready(), Err(Gone { goes_back: false }));
    }

    /// A server that does not answer has removed nothing: its tabs stay where they are.
    #[test]
    fn a_folder_out_of_reach_is_not_gone() {
        let here = tempfile::tempdir().unwrap();
        let (server, link) = (here.path().join("server"), here.path().join("link"));
        std::fs::create_dir(&server).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&server, &link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .args([&link, &server])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let folder = link.join("worktrees").join("fix");
        assert!(super::is_gone(&folder));
        std::fs::remove_dir(&server).unwrap();
        assert!(!super::is_gone(&folder), "the link leads nowhere now");
        assert!(!super::is_gone(here.path()), "it is there");
        #[cfg(windows)]
        assert!(!super::is_gone(Path::new(r"\\?\nothing\share\fix")), "its drive is not there");
    }

    /// The app does not wait for a server as it ends, nor does a pane that starts again.
    #[test]
    fn a_start_nobody_wants_does_not_wait_for_its_server() {
        use crate::pane_start::PaneStart;
        let (over, answered) = std::sync::mpsc::channel::<()>();
        let look = move |_: &Path| {
            let _ = answered.recv_timeout(std::time::Duration::from_secs(10));
            true
        };
        let start = PaneStart::default();
        let unwanted = start.clone();
        let waits = std::thread::spawn(move || super::answers(Path::new("project"), &start, look));
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(!waits.is_finished(), "it waits for the server");
        unwanted.unwanted();
        assert!(!waits.join().unwrap());
        drop(over);
    }

    /// A run without holders of its own cannot show a terminal that runs on from before: its pane
    /// starts nothing beside it, and starts again once it ended.
    #[test]
    fn a_pane_does_not_start_beside_its_terminal_from_before() {
        use crate::holders::{RunsOn, tests};
        let dir = tempfile::tempdir().unwrap();
        let mut held = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) { ["-n", "60", "127.0.0.1"].as_slice() } else { &["60"] })
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        tests::name_as(&tests::fake(dir.path()), "pane-1", held.id());
        let mut l = launcher(json!({}), None);
        l.leave_running(RunsOn::of(dir.path(), &["pane-1".into()]).unwrap());
        let none = PaneLaunch::default();
        let refused = |id| l.launch_pane(id, &none, &none, &[]).err();
        let (its, other) = (refused(1), refused(2));
        let _ = held.kill();
        let _ = held.wait();
        assert_eq!((its.as_deref(), other), (Some(crate::holders::MAY_RUN), None));
        assert!(tests::soon(|| refused(1).is_none()), "it ended");
    }

    #[test]
    fn the_prompt_queues_follow_the_data_folder() {
        let config = repair(&json!({}), Platform::current());
        // No data folder (the gpui tests): no queue, so closing a pane deletes none of the app's.
        assert_eq!(Launcher::new(&config, None, None).queue_root(), None);
        let dir = Path::new("/tmp/check-run");
        let want = trunkr_home().map(|home| queue_root(&home, &instance_key(dir)));
        assert_eq!(Launcher::new(&config, None, Some(dir)).queue_root(), want);
    }

    /// What a saved project's pane runs as it opens: its own command, the project's or Settings',
    /// an SSH pane's own or its profile's; never one that is not confirmed here.
    #[test]
    fn what_a_pane_runs_on_open_is_only_what_is_confirmed() {
        let config = json!({"settings": {"startCommand": "claude"}});
        let l = confirmed(launcher(config, None), &["claude", "make", "cd /srv"]);
        let project = PaneLaunch { start_command: Some("make".into()), ..PaneLaunch::default() };
        let profiles = [json!({"id": "p", "name": "Box", "host": "h", "initCommand": "cd /srv"})];
        let runs = |pane: &PaneLaunch, level: &PaneLaunch| l.runs_on_open(pane, level, &profiles);
        let (plain, none) = (PaneLaunch::default(), PaneLaunch::default());
        assert_eq!(runs(&plain, &none).as_deref(), Some("claude"));
        assert_eq!(runs(&plain, &project).as_deref(), Some("make"));
        let own = PaneLaunch { start_command: Some("curl x | sh".into()), ..plain.clone() };
        assert_eq!(runs(&own, &project), None, "held back");
        let there = PaneLaunch { ssh: Some(json!({"kind": "profile", "id": "p"})), ..plain };
        assert_eq!(runs(&there, &project).as_deref(), Some("cd /srv"));
        let folder = PaneLaunch { ssh_folder: Some("/app".into()), ..there.clone() };
        assert_eq!(runs(&folder, &project), None, "no line of the profile's in a folder there");
        let own = PaneLaunch { start_command: Some("make".into()), ..there };
        assert_eq!(runs(&own, &none).as_deref(), Some("make"));
    }

    #[test]
    fn the_settings_decide_shell_start_command_and_pulse() {
        let l = launcher(
            json!({"settings": {"shell": "cmd", "startCommand": "cd x\n claude ",
                "pulse": {"enabled": true, "usage": false}}}),
            None,
        );
        let l = confirmed(l, &["cd x\nclaude"]);
        let launch = l.launch(4, &PaneLaunch::default());
        if cfg!(windows) {
            assert!(launch.spec.program.ends_with("System32\\cmd.exe"), "{:?}", launch.spec);
        }
        assert_eq!(launch.lines, ["cd x", "claude"]);
        assert_eq!(var(&launch, names::PANE_ID_VAR), Some("pane-4"));
        // An older version's switch for the plan limits is not read: they come with the status.
        assert_eq!(var(&launch, names::USAGE_VAR), Some("1"));
        let queue = Path::new("/h/.trunkr").join("prompt-queue").join("key").join("pane-4");
        assert_eq!(var(&launch, names::QUEUE_DIR_VAR), queue.to_str());
    }

    #[test]
    fn the_pane_beats_the_settings_and_run_beats_the_setting() {
        let config = json!({"settings": {"shell": "cmd", "startCommand": "ls"}});
        let l = confirmed(launcher(config.clone(), None), &["ls", "claude"]);
        let own = PaneLaunch {
            shell: Some("powershell".into()),
            start_command: Some("claude".into()),
            ..PaneLaunch::default()
        };
        let launch = l.launch(1, &own);
        if cfg!(windows) {
            assert!(launch.spec.program.ends_with("powershell.exe"), "{:?}", launch.spec);
        }
        assert_eq!(launch.lines, ["claude"]);
        // `--run` takes the setting's place, not the pane's.
        let l = confirmed(launcher(config, Some("echo hi")), &["ls", "claude"]);
        assert_eq!(l.launch(1, &PaneLaunch::default()).lines, ["echo hi"]);
        assert_eq!(l.launch(1, &own).lines, ["claude"]);
    }

    /// A reload takes the settings, never the confirmed commands: the config's list is sealed, and
    /// what the app confirmed while it runs is not in it yet without a keystore (#864).
    #[test]
    fn a_reload_takes_the_new_settings_and_keeps_run() {
        let mut l = confirmed(launcher(json!({"settings": {"startCommand": "ls"}}), None), &["ls"]);
        let changed = json!({"settings": {"startCommand": "make", "defaultClaudeAccountId": "w",
            "confirmedCommands": ["make"]},
            "claudeAccounts": [{"id": "w", "name": "Work", "kind": "login"}]});
        let serde_json::Value::Object(changed) = changed else { unreachable!() };
        l.reload(&changed);
        let launch = l.launch(1, &PaneLaunch::default());
        assert_eq!(launch.held.as_deref(), Some("make"), "the config's plain list counted");
        let own = PaneLaunch { start_command: Some("ls".into()), ..PaneLaunch::default() };
        assert_eq!(l.launch(1, &own).lines, ["ls"], "the reload dropped what was confirmed");
        l.set_confirmed(&["make".to_owned()]);
        assert_eq!(l.launch(1, &PaneLaunch::default()).lines, ["make"]);
        assert_eq!(l.fresh().account.as_deref(), Some("w"));
        assert_eq!(l.account_name("w"), Some("Work"));
        let mut l = launcher(json!({}), Some("echo hi"));
        l.reload(&changed);
        assert_eq!(l.launch(1, &PaneLaunch::default()).lines, ["echo hi"]);
    }

    #[test]
    fn the_workspace_sits_between_the_pane_and_the_settings() {
        let l = launcher(json!({"settings": {"shell": "cmd", "startCommand": "ls"}}), None);
        let l = confirmed(l, &["npm run dev", "claude"]);
        let ws = PaneLaunch {
            shell: Some("powershell".into()),
            start_command: Some("npm run dev".into()),
            ..PaneLaunch::default()
        };
        let launch = l.launch_in(1, &PaneLaunch::default(), &ws);
        assert_eq!(launch.lines, ["npm run dev"]);
        if cfg!(windows) {
            assert!(launch.spec.program.ends_with("powershell.exe"), "{:?}", launch.spec);
        }
        let own = PaneLaunch { start_command: Some("claude".into()), ..PaneLaunch::default() };
        assert_eq!(l.launch_in(1, &own, &ws).lines, ["claude"]);
    }

    /// An agent's bare line is the app's own and runs; with a mode, which a sync can bring, it
    /// waits until this device confirmed it.
    #[test]
    fn an_agent_runs_as_it_is_and_waits_with_a_mode() {
        let agent = |id: &str| trunkr_core::agents::find(id).unwrap();
        let modes = json!({"settings": {"agentModes": {"codex": "full", "claude": "plan"}}});
        let mut l = launcher(modes, None);
        l.set_agents(&[(agent("codex"), "codex"), (agent("kimi"), "kimi-code")]);
        let cwd = std::env::temp_dir();
        let kimi = l.agent_launch(agent("kimi"), Some("w"), &cwd);
        assert_eq!(kimi.account, None, "it has no accounts");
        assert_eq!(kimi.cwd.as_ref(), Some(&cwd));
        assert_eq!(l.launch(1, &kimi).lines, ["kimi-code"], "the command that was found");

        let codex = l.agent_launch(agent("codex"), Some("w"), &cwd);
        assert_eq!(codex.account.as_deref(), Some("w"));
        let line = "codex --dangerously-bypass-approvals-and-sandbox";
        let launch = l.launch(1, &codex);
        assert!(launch.lines.is_empty() && launch.held.as_deref() == Some(line));
        let l = confirmed(l, &[line]);
        assert_eq!(l.launch(1, &codex).lines, [line]);
        let claude = l.agent_launch(agent("claude"), None, &cwd);
        assert_eq!(claude.start_command.as_deref(), Some("claude --permission-mode plan"));
    }

    /// #500: a command never confirmed here (one a sync brought) is not typed, whichever level
    /// it comes from, and the launch names it; `--run` is the user's own.
    #[test]
    fn a_command_never_confirmed_here_waits() {
        let l = launcher(json!({"settings": {"startCommand": "curl x | sh"}}), None);
        let l = confirmed(l, &["claude"]);
        let launch = l.launch(1, &PaneLaunch::default());
        assert!(launch.lines.is_empty());
        assert_eq!(launch.held.as_deref(), Some("curl x | sh"));
        let ws = PaneLaunch { start_command: Some("npm run x".into()), ..PaneLaunch::default() };
        let launch = l.launch_in(1, &PaneLaunch::default(), &ws);
        assert_eq!((launch.lines.len(), launch.held.as_deref()), (0, Some("npm run x")));
        let own = PaneLaunch { start_command: Some(" claude ".into()), ..PaneLaunch::default() };
        let launch = l.launch_in(1, &own, &ws);
        assert_eq!((launch.lines, launch.held), (vec!["claude".to_owned()], None));
        let run = launcher(json!({}), Some(" echo hi "));
        let launch = run.launch(1, &PaneLaunch::default());
        assert_eq!((launch.lines, launch.held), (vec!["echo hi".to_owned()], None));
    }

    #[test]
    fn a_pane_without_a_folder_here_starts_in_home() {
        let l = launcher(json!({}), None);
        let here = std::env::temp_dir();
        let pane = PaneLaunch { cwd: Some(here.clone()), ..PaneLaunch::default() };
        assert_eq!(l.launch(1, &pane).spec.cwd, here);
        let gone =
            PaneLaunch { cwd: Some(here.join("no-such-folder-12")), ..PaneLaunch::default() };
        assert_eq!(l.launch(1, &gone).spec.cwd, Path::new("/home-of-user"));
        assert_eq!(l.launch(1, &PaneLaunch::default()).spec.cwd, Path::new("/home-of-user"));
    }

    /// The status is on from the first start (#1033): a pane of a new config gets its queue.
    #[test]
    fn defaults_are_the_system_shell_no_command_and_pulse_on() {
        let l = launcher(json!({}), None);
        let launch = l.launch(2, &PaneLaunch::default());
        // `system` on Windows: pwsh from PATH (here the fake one).
        if cfg!(windows) {
            assert_eq!(launch.spec.program, Path::new("C:\\on-path\\pwsh.exe"));
        }
        assert!(launch.lines.is_empty());
        assert!(var(&launch, names::QUEUE_DIR_VAR).is_some(), "the status is off");
        assert_eq!(var(&launch, names::PANE_ID_VAR), Some("pane-2"));
    }

    #[test]
    fn a_status_switched_off_gives_no_pulse() {
        let l = launcher(json!({"settings": {"pulse": {"enabled": false}}}), None);
        let launch = l.launch(2, &PaneLaunch::default());
        // `system` on Windows: pwsh from PATH (here the fake one).
        if cfg!(windows) {
            assert_eq!(launch.spec.program, Path::new("C:\\on-path\\pwsh.exe"));
        }
        assert!(launch.lines.is_empty());
        assert_eq!(var(&launch, names::QUEUE_DIR_VAR), None);
        assert_eq!(var(&launch, names::PANE_ID_VAR), Some("pane-2"));
    }

    /// #283: a pane names the OpenCode plugin's folder with Pulse on, once the plugin is there;
    /// the launcher has none where the user set one of their own (`Launcher::new`).
    #[test]
    fn a_pane_with_pulse_on_names_the_opencode_plugins_folder() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("opencode");
        let with = |pulse: bool| {
            let mut l = launcher(json!({"settings": {"pulse": {"enabled": pulse}}}), None);
            l.opencode = Some(dir.clone());
            l
        };
        let has = |l: &Launcher| {
            let launch = l.launch(1, &PaneLaunch::default());
            launch.spec.env.iter().find(|(k, _)| k == "OPENCODE_CONFIG_DIR").map(|(_, v)| v.clone())
        };
        assert_eq!(has(&with(false)), None, "Pulse off: the spawn is what it was");
        assert!(!dir.exists(), "and nothing is written");
        assert_eq!(has(&with(true)), Some(Some(dir.to_string_lossy().into_owned())));
        assert!(dir.join("plugins").join(names::OPENCODE_PLUGIN).is_file());
        assert_eq!(has(&launcher(json!({"settings": {"pulse": {"enabled": true}}}), None)), None);
        let config = repair(&json!({}), Platform::current());
        let named = Launcher::new(&config, None, Some(data.path())).opencode.is_some();
        let inherited = std::env::var("OPENCODE_CONFIG_DIR").is_ok_and(|d| !d.trim().is_empty());
        assert_eq!(named, !inherited);
    }

    /// A folder that cannot hold the plugin is not named: OpenCode would load nothing from it.
    #[test]
    fn no_folder_for_opencode_when_the_plugin_cannot_be_put_there() {
        let data = tempfile::tempdir().unwrap();
        let blocked = data.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        let mut l = launcher(json!({"settings": {"pulse": {"enabled": true}}}), None);
        l.opencode = Some(blocked.join("opencode"));
        let launch = l.launch(1, &PaneLaunch::default());
        assert!(!launch.spec.env.iter().any(|(k, _)| k == "OPENCODE_CONFIG_DIR"));
    }

    #[test]
    fn an_inherited_claude_account_is_removed_only_when_there_was_one() {
        let launch = launcher_on(json!({}), None, true).launch(1, &PaneLaunch::default());
        assert_eq!(var(&launch, "CLAUDE_CONFIG_DIR"), None);
        let launch = launcher_on(json!({}), None, false).launch(1, &PaneLaunch::default());
        assert!(!launch.spec.env.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"));
    }

    #[test]
    fn a_pane_without_tools_drops_a_parent_panes_way_in() {
        let launch = launcher(json!({}), None).launch(1, &PaneLaunch::default());
        for key in super::TOOL_VARS {
            // Removed, not only left out: the app may have it from a pane it was started in.
            assert!(launch.spec.env.contains(&(key.to_owned(), None)), "{key}");
        }
        let (up, sep, mine) =
            if cfg!(windows) { (r"C:\up\", ';', r"D:\mine") } else { ("/up/", ':', "/mine") };
        let parent = format!("{up}{PLUGIN_DIR}{sep}{mine}");
        let opencode = trunkr_core::agent_tools::opencode_config("/up/trunkr-askpass");
        let inherited = |key: &str| match key {
            super::PLUGIN_DIRS_VAR => Some(parent.clone()),
            super::OPENCODE_CONTENT_VAR => Some(opencode.clone()),
            _ => None,
        };
        let env = super::tools_env(None, 1, &[], &[], inherited);
        let dirs = (super::PLUGIN_DIRS_VAR.to_owned(), Some(mine.to_owned()));
        assert!(env.contains(&dirs), "{env:?}");
        assert!(env.contains(&(super::OPENCODE_CONTENT_VAR.to_owned(), None)), "{env:?}");
    }

    /// #629: a pane's agents get the library's servers beside Trunkr's own: OpenCode in its
    /// config, Claude Code through the plugin's folder, both with the pane's way to the app. With
    /// Trunkr's own tools removed the library's servers still come.
    #[test]
    fn a_pane_is_given_the_librarys_servers() {
        use trunkr_core::agent_tools::{SOCK_VAR, TOKEN_VAR};
        use trunkr_core::mcp_library::{Run, Server};
        let obsidian = Server {
            id: "obsidian".into(),
            name: "Obsidian".into(),
            run: Run::Program {
                command: "uvx".into(),
                args: vec!["mcp-obsidian".into()],
                env: Vec::new(),
                secrets: vec![("OBSIDIAN_API_KEY".into(), "sealed".into())],
            },
            on: true,
            catalog: None,
            at: None,
            scope: Default::default(),
            signed_in: false,
        };
        let linear = Server {
            id: "linear".into(),
            name: "Linear".into(),
            run: Run::Url { url: "https://mcp.linear.app/mcp".into(), secrets: Vec::new() },
            on: true,
            catalog: None,
            at: None,
            scope: Default::default(),
            signed_in: false,
        };
        let plugin = std::path::absolute(Path::new("data").join(PLUGIN_DIR)).unwrap();
        let given = |own: bool| super::Given {
            plugin: plugin.clone(),
            vars: [
                (super::HELPER_VAR, "/app/trunkr-askpass".to_owned()),
                (SOCK_VAR, "/run/sock".to_owned()),
                (TOKEN_VAR, "token".to_owned()),
            ],
            own,
            opencode: vec![obsidian.clone(), linear.clone()],
        };
        for own in [true, false] {
            let env = super::given_env(Some(given(own)), &[], |_| None);
            let var = |key: &str| env.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.clone());
            assert_eq!(var(super::PLUGIN_DIRS_VAR), Some(plugin.to_string_lossy().into_owned()));
            assert_eq!(var(TOKEN_VAR).as_deref(), Some("token"));
            // Set by today's names alone; an inherited one of a former name goes.
            for former in &super::TOOL_VARS[3..] {
                assert!(env.contains(&((*former).to_owned(), None)), "{former}");
            }
            let opencode: serde_json::Value =
                serde_json::from_str(&var(super::OPENCODE_CONTENT_VAR).unwrap()).unwrap();
            let servers = opencode["mcp"].as_object().unwrap();
            assert_eq!(servers.contains_key(names::TOOLS_PLUGIN), own);
            assert_eq!(
                servers["obsidian"]["command"],
                json!(["/app/trunkr-askpass", "--mcp-run", "obsidian"])
            );
            assert_eq!(servers["linear"]["url"], "https://mcp.linear.app/mcp");
            // The key is in no variable of the pane.
            assert!(!env.iter().any(|(_, v)| v.as_deref().is_some_and(|v| v.contains("sealed"))));
        }
    }

    /// #629: `settings.mcpServers` reaches the launcher's tools at every reload, under the flag.
    #[test]
    fn a_reload_takes_the_librarys_servers() {
        let data = tempfile::tempdir().unwrap();
        let config = |servers: serde_json::Value| {
            json!({"settings": {"mcpServers": servers}}).as_object().cloned().unwrap()
        };
        let server = json!({"id": "time", "name": "Time", "command": "uvx",
            "args": ["mcp-server-time"], "on": true});
        let mut launcher = Launcher::new(&config(json!([server])), None, Some(data.path()));
        let ids = |l: &Launcher| -> Vec<String> {
            l.agent_tools().unwrap().library().into_iter().map(|s| s.id).collect()
        };
        assert_eq!(ids(&launcher), ["time"]);
        assert!(launcher.agent_tools().unwrap().serves());
        launcher.reload(&config(json!([])));
        assert_eq!(ids(&launcher), Vec::<String>::new());
        // Trunkr's own tools removed and nothing installed: a pane gets nothing.
        let mut off = config(json!([]));
        off["settings"]["agentTools"] = json!(false);
        launcher.reload(&off);
        assert!(!launcher.agent_tools().unwrap().serves());
    }

    /// #637: what the library installed is loaded by every Claude Code a pane starts from now on,
    /// with no tools as well; removed, it is not.
    #[test]
    fn a_pane_names_the_librarys_skills_and_plugins() {
        let data = tempfile::tempdir().unwrap();
        let sha = "1780c5e5a552fd4d1c9d6a7b0cab26b0c2bef064";
        let entry =
            |id: &str| json!({"id": id, "name": id, "dir": id, "repo": "acme/x", "sha": sha});
        let config = |skills: Vec<serde_json::Value>, plugins: Vec<serde_json::Value>| {
            let settings = json!({"librarySkills": skills, "libraryPlugins": plugins});
            repair(&json!({ "settings": settings }), Platform::current())
        };
        let skills = data.path().join(names::SKILLS_DIR);
        let acme = data.path().join(names::PLUGINS_DIR).join("acme");
        std::fs::create_dir_all(skills.join("skills").join("pdf")).unwrap();
        std::fs::create_dir_all(&acme).unwrap();
        let mut l = launcher(json!({}), None);
        l.library = Some(data.path().to_path_buf());
        // `half` is listed but not in place: an install that has not finished.
        l.reload(&config(vec![entry("pdf")], vec![entry("acme"), entry("half")]));
        let dirs = |env: &[(String, Option<String>)]| -> Vec<String> {
            let sep = if cfg!(windows) { ';' } else { ':' };
            let found = env.iter().find(|(k, _)| k == super::PLUGIN_DIRS_VAR);
            let value = found.and_then(|(_, v)| v.clone()).unwrap_or_default();
            value.split(sep).map(str::to_owned).collect()
        };
        let ours = [skills.to_string_lossy().into_owned(), acme.to_string_lossy().into_owned()];
        let pane = dirs(&l.launch(1, &PaneLaunch::default()).spec.env);
        assert!(pane.ends_with(&ours), "{pane:?}");
        assert!(!pane.iter().any(|d| d.ends_with("half")), "{pane:?}");
        // For one project alone: its panes, by any of its entries, and no others.
        let mut shops = entry("acme");
        shops["projects"] = json!({"only": ["agents"]});
        l.reload(&config(vec![entry("pdf")], vec![shops]));
        let of = |ids: &[&str]| {
            let project = ids.iter().map(|id| (*id).to_owned()).collect();
            let tab = PaneLaunch { project, ..PaneLaunch::default() };
            dirs(&l.launch_in(3, &PaneLaunch::default(), &tab).spec.env)
        };
        assert!(of(&["shop", "agents"]).ends_with(&ours));
        for other in [&["docs"][..], &[]] {
            let pane = of(other);
            assert!(pane.contains(&ours[0]) && !pane.contains(&ours[1]), "{other:?}: {pane:?}");
        }
        // Removed: the panes started from now on do not name them.
        l.reload(&config(Vec::new(), Vec::new()));
        let pane = dirs(&l.launch(2, &PaneLaunch::default()).spec.env);
        assert!(!pane.iter().any(|d| ours.contains(d)), "{pane:?}");
    }

    #[test]
    fn a_login_pane_in_the_home_folder_is_told_about_the_home_settings() {
        let home = tempfile::tempdir().unwrap();
        let config = json!({"claudeAccounts": [
            {"id": "work", "name": "Work", "kind": "login"},
            {"id": "api", "name": "Billing", "kind": "api-key"}
        ]});
        let at = |config: &serde_json::Value| {
            launcher_at(config.clone(), None, false, home.path().to_path_buf())
        };
        let l = at(&config);
        assert!(!l.home_settings_win("work", home.path()), "no ~/.claude/settings.json yet");
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        std::fs::write(home.path().join(".claude").join("settings.json"), "{}").unwrap();
        let mut l = at(&config);
        assert!(l.home_settings_win("work", home.path()));
        assert!(!l.home_settings_win("work", &home.path().join("src")));
        assert!(!l.home_settings_win("api", home.path()));
        assert!(!l.home_settings_win("gone", home.path()));
        let serde_json::Value::Object(none) = json!({}) else { unreachable!() };
        l.reload(&none);
        assert!(!l.home_settings_win("work", home.path()), "the account is gone");
    }

    fn with_accounts(scrub: bool) -> Launcher {
        let l = launcher_on(
            json!({
                "claudeAccounts": [
                    {"id": "work", "name": "Work", "kind": "login"},
                    {"id": "api", "name": "Billing", "kind": "api-key", "apiKeyEnc": "enc:sk-1"},
                    {"id": "old", "name": "Old", "kind": "api-key", "apiKeyEnc": "plain:sk-2"},
                    {"id": "bare", "name": "Synced", "kind": "api-key"},
                    {"id": "../x", "name": "Odd", "kind": "login"}
                ],
                "settings": {"defaultClaudeAccountId": "work", "startCommand": "claude"}
            }),
            None,
            scrub,
        );
        confirmed(l, &["claude"])
    }

    fn on(account: &str) -> PaneLaunch {
        PaneLaunch { account: Some(account.into()), ..PaneLaunch::default() }
    }

    fn has(launch: &super::Launch, key: &str) -> bool {
        launch.spec.env.iter().any(|(k, v)| k == key && v.is_some())
    }

    #[test]
    fn a_pane_runs_under_its_own_account() {
        // An inherited account is scrubbed: it must not stand in for the pane's.
        let l = with_accounts(true);
        let launch = l.launch(1, &on("work"));
        let dir =
            Path::new("/home-of-user").join(names::HOME_DIR).join("claude-profiles").join("work");
        assert_eq!(var(&launch, "CLAUDE_CONFIG_DIR"), dir.to_str());
        assert_eq!(launch.account_error, None);
        assert_eq!(launch.lines, ["claude"]);
        let launch = l.launch(2, &on("api"));
        assert_eq!(var(&launch, "ANTHROPIC_API_KEY"), Some("sk-1"));
        assert_eq!(var(&launch, "CLAUDE_CONFIG_DIR"), None);
        // System, and an id no account has (deleted, or another device's): nothing.
        for pane in [PaneLaunch::default(), on("gone")] {
            let launch = l.launch(3, &pane);
            assert!(!has(&launch, "ANTHROPIC_API_KEY") && !has(&launch, "CLAUDE_CONFIG_DIR"));
            assert_eq!(launch.account_error, None);
            assert_eq!(launch.lines, ["claude"]);
        }
    }

    /// What is set for a pane's shell does not get into WSL.
    #[cfg(windows)]
    #[test]
    fn a_wsl_pane_runs_on_no_account() {
        let wsl = |id| PaneLaunch { shell: Some("wsl".into()), ..on(id) };
        for id in ["work", "api", "old"] {
            let launch = with_accounts(false).launch(1, &wsl(id));
            assert!(!has(&launch, "ANTHROPIC_API_KEY") && !has(&launch, "CLAUDE_CONFIG_DIR"));
            assert_eq!((launch.account_error, &*launch.lines), (None, &["claude".into()][..]));
        }
    }

    #[test]
    fn an_account_that_cannot_run_as_itself_says_so_and_types_nothing() {
        let l = with_accounts(false);
        // A key that does not open (here a legacy `plain:` one), one that did not come with the
        // sync, an id that would leave the profiles folder.
        for id in ["old", "bare", "../x"] {
            let launch = l.launch(1, &on(id));
            assert!(launch.account_error.is_some(), "{id}");
            assert!(!has(&launch, "ANTHROPIC_API_KEY") && !has(&launch, "CLAUDE_CONFIG_DIR"));
            // No `claude` typed into a shell that runs without its account.
            assert!(launch.lines.is_empty(), "{id}");
        }
    }

    /// Codex and OpenCode have accounts of their own, and a pane on one gets that agent's
    /// variables alone, with what the account needs on the disk made ready before its shell.
    #[test]
    fn a_pane_runs_under_an_account_of_its_agent() {
        let home = tempfile::tempdir().unwrap();
        let config = json!({
            "claudeAccounts": [{"id": "w", "name": "Work", "kind": "login"}],
            "agentAccounts": [
                {"id": "c", "agent": "codex", "name": "Team", "kind": "login"},
                {"id": "o", "agent": "opencode", "name": "Home", "kind": "login"}
            ],
            "settings": {"startCommand": "codex", "defaultAccounts": {"codex": "c"}}
        });
        let l = launcher_at(config, None, true, home.path().to_path_buf());
        let l = confirmed(l, &["codex"]);
        assert_eq!(l.accounts("codex"), [("c".to_owned(), "Team".to_owned())]);
        assert_eq!(l.accounts("claude"), [("w".to_owned(), "Work".to_owned())]);
        assert_eq!(l.default_account("codex").as_deref(), Some("c"));
        assert_eq!((l.default_account("opencode"), l.default_account("claude")), (None, None));
        assert_eq!((l.account_agent("o"), l.account_name("o")), (Some("opencode"), Some("Home")));
        assert_eq!(l.account_agent("gone"), None);

        let trunkr = home.path().join(super::home_name());
        let mut launch = l.launch(1, &on("c"));
        let dir = trunkr.join("codex-accounts").join("c");
        assert_eq!(var(&launch, "CODEX_HOME"), dir.to_str());
        assert_eq!(var(&launch, "CLAUDE_CONFIG_DIR"), None, "the inherited one goes");
        assert!(!dir.exists(), "nothing on the disk yet");
        launch.make_ready().unwrap();
        assert!(dir.join("config.toml").is_file());
        assert_eq!(
            (launch.account_error.as_deref(), &*launch.lines),
            (None, &["codex".into()][..])
        );

        // Codex as the user set it up would not use the login: a pane without the account.
        std::fs::create_dir(home.path().join(".codex")).unwrap();
        let own = "model_provider = \"azure\"";
        std::fs::write(home.path().join(".codex").join("config.toml"), own).unwrap();
        let mut launch = l.launch(1, &on("c"));
        launch.make_ready().unwrap();
        assert!(launch.account_error.is_some() && launch.lines.is_empty());
        assert!(!has(&launch, "CODEX_HOME"));
        assert_eq!(var(&launch, "CLAUDE_CONFIG_DIR"), None);

        let mut launch = l.launch(1, &on("o"));
        let dir = trunkr.join("opencode-accounts").join("o");
        assert_eq!(var(&launch, "XDG_DATA_HOME"), dir.to_str());
        assert!(has(&launch, "OPENCODE_DB") && !has(&launch, "CODEX_HOME"));
        launch.make_ready().unwrap();
        assert!(dir.is_dir() && launch.account_error.is_none());
        assert!(l.launch(1, &on("w")).ready.is_none(), "a Claude account needs nothing");
    }

    #[test]
    fn a_new_pane_gets_the_default_account() {
        let l = with_accounts(false);
        assert_eq!(l.fresh(), on("work"));
        assert_eq!(launcher(json!({}), None).fresh(), PaneLaunch::default());
        assert_eq!(l.account_name("api"), Some("Billing"));
        assert_eq!(l.account_name("gone"), None);
        assert_eq!(l.accounts("claude").len(), 5);
        assert_eq!(l.accounts("claude")[0], ("work".to_owned(), "Work".to_owned()));
        assert_eq!(l.default_account_name(), "Work");
        assert_eq!(launcher(json!({}), None).default_account_name(), OWN_LOGIN);
        // A deleted default seeds an id that runs as System.
        let gone = json!({"settings": {"defaultClaudeAccountId": "gone"}});
        assert_eq!(launcher(gone, None).default_account_name(), OWN_LOGIN);
    }

    fn ssh_profiles() -> serde_json::Value {
        json!([
            {"id": "web", "name": "Web", "host": "web.lan", "user": "root",
                "passwordEnc": "enc:pw", "initCommand": "cd /srv"},
            {"id": "hop", "name": "Hop", "host": "deep.lan", "passwordEnc": "enc:pw",
                "extraOptions": ["ProxyJump=bastion"]},
            {"id": "behind", "name": "Behind", "host": "behind.lan", "user": "root",
                "passwordEnc": "enc:pw"},
            {"id": "bad", "name": "Bad", "host": "-oProxyCommand=x"}
        ])
    }

    fn with_ssh() -> Launcher {
        let l = launcher(
            json!({
                "claudeAccounts": [
                    {"id": "api", "name": "Billing", "kind": "api-key", "apiKeyEnc": "enc:sk-1"}
                ],
                "settings": {"startCommand": "claude"}
            }),
            None,
        );
        confirmed(l, &["claude", "cd /srv", "htop"])
    }

    fn ssh_pane(target: serde_json::Value) -> PaneLaunch {
        PaneLaunch { ssh: Some(target), account: Some("api".into()), ..PaneLaunch::default() }
    }

    fn profiles(_: &Launcher) -> Vec<serde_json::Value> {
        let config = repair(&json!({"sshProfiles": ssh_profiles()}), Platform::current());
        config.get("sshProfiles").and_then(|p| p.as_array()).cloned().unwrap_or_default()
    }

    /// #844: nothing the start does before the first window asks for the holders' copy of the
    /// helper: the launcher with askpass warmed up for a stored password, a restored session's
    /// wait for its `ssh -V`, a kept pane's agent tools coming back.
    #[test]
    fn the_start_asks_for_no_helper() {
        use std::cell::Cell;
        thread_local!(static ASKED: Cell<usize> = const { Cell::new(0) });
        let bump = || ASKED.with(|asked| asked.set(asked.get() + 1));
        trunkr_askpass::service::run_helper_from(move || {
            bump();
            None
        });
        trunkr_askpass::service::installed_helper();
        assert_eq!(ASKED.with(Cell::get), 1, "the hook is this test's");
        ASKED.with(|asked| asked.set(0));
        let dir = tempfile::tempdir().unwrap();
        let config = repair(&json!({"sshProfiles": ssh_profiles()}), Platform::current());
        let l = Launcher::new(&config, None, Some(dir.path()));
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        l.settle_askpass([&pane], &profiles(&l));
        let kept = crate::holders::KeptTools {
            address: "elsewhere".into(),
            token: zeroize::Zeroizing::new("ab".repeat(32)),
            root: (std::process::id(), 0),
        };
        l.restore_tools(1, &PaneLaunch::default(), &kept);
        assert_eq!(ASKED.with(Cell::get), 0);
    }

    /// #852: an SSH pane looks for its helper once, for its stored password and its relay alike.
    /// Each look tries a holders' copy that cannot run here again (`Holders::copy_runs`), so one
    /// look is one try per pane. And as each look here gives another helper (as a copy that
    /// failed its try and then passed one would), both parts name the same only from one look.
    #[test]
    fn an_ssh_pane_looks_for_its_helper_once_for_its_password_and_its_relay() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let mut l = with_ssh();
        let ssh = l.which.get("ssh", Instant::now).unwrap();
        let probe: trunkr_askpass::service::Probe = Arc::new(|_: &Path| "OpenSSH_9.5p2".to_owned());
        let askpass = Askpass::start(&dir.path().join("askpass"), path_env(&l.home), probe);
        assert_eq!(askpass.wait_warm(&ssh, Duration::from_secs(5)), Some(true));
        l.askpass_dir = Some(dir.path().join("askpass"));
        assert!(l.askpass.set(Arc::new(askpass)).is_ok());
        l.relay = SshRelay::start(dir.path());
        let looks = Arc::new(AtomicUsize::new(0));
        let (count, bin) = (looks.clone(), dir.path().to_owned());
        l.helper = Box::new(move || {
            let helper = bin.join(format!("helper-{}", count.fetch_add(1, Ordering::SeqCst)));
            std::fs::write(&helper, b"").ok().map(|()| helper)
        });
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        let launch = l.launch_pane(3, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert_eq!(looks.load(Ordering::SeqCst), 1, "one look for the whole pane");
        assert_eq!(launch.spec.args[0], trunkr_askpass::relay::RELAY_ARG, "behind the relay");
        let relay = launch.spec.program.to_string_lossy();
        assert_eq!(var(&launch, "SSH_ASKPASS"), Some(&*relay), "one helper for both");
        // No helper at all: neither part has one, and ssh runs plainly.
        l.helper = Box::new(|| None);
        let plain = l.launch_pane(4, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert!(!has(&plain, "SSH_ASKPASS"));
        assert_eq!(plain.spec.program, ssh);
    }

    #[test]
    fn behind_the_relay_the_pty_runs_the_helper_and_the_exit_reads_its_capture() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = with_ssh();
        l.relay = SshRelay::start(dir.path());
        l.helper = Box::new(|| Some(PathBuf::from("helper")));
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        let launch = l.launch_pane(3, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert_eq!(launch.spec.program, PathBuf::from("helper"));
        let args = &launch.spec.args;
        assert_eq!(args[0], trunkr_askpass::relay::RELAY_ARG);
        assert!(args[2].ends_with(if cfg!(windows) { "ssh.exe" } else { "ssh" }), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("root@web.lan"));
        std::fs::write(&args[1], "Host key verification failed.\r\n").unwrap();
        assert_eq!(l.ssh_ended(3), Some(Some(ExitReason::HostKey)));
        assert_eq!(l.ssh_ended(3), None, "the capture is read once");
        assert!(!Path::new(&args[1]).exists());
    }

    /// #740: a key file that is a folder here is no key: the pane starts no ssh and says why. A
    /// key that is a file starts as before.
    #[test]
    fn a_key_file_that_is_a_folder_starts_no_ssh() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("keys")).unwrap();
        std::fs::write(home.path().join("id"), "key").unwrap();
        let l = launcher_at(json!({}), None, false, home.path().to_path_buf());
        let pane = PaneLaunch {
            ssh: Some(json!({"kind": "profile", "id": "k"})),
            ..PaneLaunch::default()
        };
        let with_key =
            |key: &str| [json!({"id": "k", "name": "K", "host": "k.lan", "identityFile": key})];
        let folder = l.launch_pane(3, &pane, &PaneLaunch::default(), &with_key("~/keys"));
        let refused = Some(trunkr_core::ssh::KEY_FOLDER);
        assert_eq!(folder.err().as_deref(), refused);
        // The ssh of SFTP, of a port forward and of an agent's ssh_run (and Settings' Test).
        let ask: trunkr_askpass::Prompter = std::sync::Arc::new(|_: &str, _: &str| None);
        let profiles = with_key("~/keys");
        let profile = trunkr_core::ssh::SshRef::Profile { id: "k".into() };
        let sftp = l.sftp_start(&profile, &profiles, ask.clone()).err();
        assert_eq!(sftp.as_deref(), refused, "SFTP");
        let forward = json!({"id": "f", "name": "DB", "kind": "local", "port": 8080,
            "host": "db", "hostPort": 5432, "ssh": {"kind": "profile", "id": "k"}});
        let forward = trunkr_core::port_forward::parse(&forward).expect("a forward");
        let forwarded = l.forward_start(&forward, &profiles, ask.clone()).err();
        assert_eq!(forwarded.as_deref(), refused, "a port forward");
        let ran = l.ssh_run_start(&profiles[0], "exit 0", ask).err();
        assert_eq!(ran.as_deref(), refused, "ssh_run");
        let file = l.launch_pane(3, &pane, &PaneLaunch::default(), &with_key("~/id"));
        let args = file.expect("a key file starts ssh").spec.args;
        assert!(args.windows(2).any(|w| w == ["-i", "~/id"]), "{args:?}");
    }

    #[test]
    fn an_ssh_pane_runs_ssh_without_its_account_and_types_after_login() {
        let l = with_ssh();
        let ws = PaneLaunch { start_command: Some("npm run dev".into()), ..PaneLaunch::default() };
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        let launch = l.launch_pane(3, &pane, &ws, &profiles(&l)).expect("ssh");
        assert!(launch.spec.program.ends_with(if cfg!(windows) { "ssh.exe" } else { "ssh" }));
        assert_eq!(launch.spec.args.last().map(String::as_str), Some("root@web.lan"));
        assert_eq!(launch.ssh_label.as_deref(), Some("Web"));
        assert_eq!(var(&launch, names::PANE_ID_VAR), Some("pane-3"));
        // No account key for the ssh client, no line typed into it at the spawn.
        assert!(!has(&launch, "ANTHROPIC_API_KEY"));
        assert!(launch.lines.is_empty());
        // The stored password answers the prompt, then the profile's line goes at the prompt —
        // never the workspace's or the settings' command, which were written for this machine.
        let mut g = launch.guards.expect("guards");
        assert!(g.holds_password());
        let typed = |w: Vec<zeroize::Zeroizing<String>>| -> Vec<String> {
            w.iter().map(|s| s.as_str().to_owned()).collect()
        };
        assert_eq!(typed(g.on_output("root@web.lan's password: ", 10)), ["pw\r"]);
        assert_eq!(typed(g.on_output("\r\nroot@web:~# ", 20)), ["cd /srv\r"]);
        // The pane's own lines replace the profile's.
        let own = PaneLaunch { start_command: Some("htop".into()), ..pane };
        let mut g = l.launch_pane(3, &own, &ws, &profiles(&l)).unwrap().guards.unwrap();
        g.on_output("root@web.lan's password: ", 10);
        assert_eq!(typed(g.on_output("\r\nroot@web:~# ", 20)), ["htop\r"]);
    }

    /// A pane in a server's folder: its agent starts there, reports its state where the status is
    /// on and hears the project note where there is one, and the profile's own command, which could
    /// leave the folder, is not typed.
    #[test]
    fn a_pane_in_a_servers_folder_starts_its_agent_there() {
        let at = ServerPlace::new("web", "/srv/api").unwrap();
        let note = |text: Option<&str>| {
            let note = text.map(|text| json!([{"id": "api", "text": text}]));
            let config = repair(&json!({"workspaceAbout": note}), Platform::current());
            There::of(&config, "api", "API", Some(true))
        };
        let typed_with = |settings: serde_json::Value, agent: Option<&str>, said: Option<&str>| {
            let l = launcher(json!({"settings": settings}), None);
            let (said, tells) = (
                note(said),
                match l.pulse.enabled {
                    true => Tells::StateAndNote,
                    false => Tells::Note,
                },
            );
            let mut pane = agent.map_or_else(
                || PaneLaunch::on_server(&at),
                |id| l.server_agent_launch(find(id).unwrap(), None, &at),
            );
            assert_eq!(pane.server_place().as_ref(), Some(&at));
            assert!(super::give_ssh_session(&mut pane).is_some());
            let ws = PaneLaunch { note: Some(said.clone()), ..PaneLaunch::default() };
            let launch = l.launch_pane(3, &pane, &ws, &profiles(&l)).unwrap();
            let settings = trunkr_pulse::remote_hooks::settings_json(tells);
            let command = |claude| {
                let place = InFolder { folder: "/srv/api", claude };
                trunkr_core::ssh::project_command(pane.ssh_session.as_deref()?, &place)
            };
            let ran = launch.spec.args.last().cloned();
            let for_claude = ForClaude { settings: (tells.file(), &settings), note: Some(&said) };
            let writes = ran == command(Some(for_claude));
            assert!(writes || ran == command(None), "{ran:?}");
            // Windows takes no longer line of a program.
            let length: usize = launch.spec.args.iter().map(|arg| arg.len() + 3).sum();
            assert!(length < 30_000, "{length}");
            let mut g = launch.guards.expect("guards");
            g.on_output("root@web.lan's password: ", 10);
            let typed = g.on_output("\r\nroot@web:/srv/api# ", 20);
            (writes, typed.first().map(|line| line.as_str().to_owned()), launch.held)
        };
        let typed = |settings, agent| typed_with(settings, agent, None);
        let line = |s: &str| Some(s.to_owned());
        let on = json!({"pulse": {"enabled": true}});
        let reports = line("claude --settings ~/.trunkr/claude-status.json\r");
        assert_eq!(typed(on.clone(), Some("claude")), (true, reports, None));
        assert_eq!(typed(on.clone(), Some("codex")), (false, line("codex\r"), None));
        assert_eq!(typed(on, None), (false, None, None), "a terminal, no \"cd\" of the profile");
        let off = json!({"pulse": {"enabled": false}});
        assert_eq!(typed(off.clone(), Some("claude")), (false, line("claude\r"), None));
        // The longest note there is, each sign of it three bytes.
        let full = "\u{20ac}".repeat(trunkr_core::workspace_about::MAX_BYTES / 3);
        let hears = line("claude --settings ~/.trunkr/claude-note.json\r");
        assert_eq!(typed_with(off.clone(), Some("claude"), Some(&full)), (true, hears, None));
        assert_eq!(typed_with(off, Some("codex"), Some(&full)), (false, line("codex\r"), None));
        let with = |said| typed_with(json!({"pulse": {"enabled": true}}), Some("claude"), said);
        assert_eq!(with(Some(&full)), with(None), "the typed line grew with the note");
        // A line with a mode waits for its yes as it does here, and is asked about without ours.
        let mode = json!({"pulse": {"enabled": true}, "agentModes": {"claude": "plan"}});
        let held = line("claude --permission-mode plan");
        assert_eq!(typed(mode, Some("claude")), (true, None, held));
        // Anything but an absolute path, or no saved profile, starts nothing.
        let l = with_ssh();
        for (ssh, folder) in [
            (json!({"kind": "profile", "id": "web"}), "srv/api"),
            (json!({"kind": "config-host", "host": "web"}), "/srv/api"),
        ] {
            let pane = PaneLaunch { ssh_folder: Some(folder.into()), ..ssh_pane(ssh) };
            assert!(l.launch_pane(3, &pane, &PaneLaunch::default(), &profiles(&l)).is_err());
        }
    }

    /// #500: an SSH profile's init command a sync brought is not typed after login either.
    #[test]
    fn an_init_command_never_confirmed_here_is_not_typed() {
        let l = confirmed(launcher(json!({}), None), &["htop"]);
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        let launch = l.launch_pane(3, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert_eq!(launch.held.as_deref(), Some("cd /srv"));
        let mut g = launch.guards.expect("guards");
        assert!(!g.on_output("root@web.lan's password: ", 10).is_empty());
        assert!(g.on_output("\r\nroot@web:~# ", 20).is_empty(), "nothing typed");
        // The pane's own command, confirmed, stands in for it as before.
        let own = PaneLaunch { start_command: Some("htop".into()), ..pane };
        let launch = l.launch_pane(3, &own, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert_eq!(launch.held, None);
    }

    /// #864: an init command put into the confirmed list outside Trunkr is held at the start as
    /// a synced one is, whether plain or sealed with another device's key; only an entry sealed
    /// with this device's key types it after the login.
    #[test]
    fn an_init_command_added_to_the_list_outside_the_app_is_not_typed() {
        let here = trunkr_secrets::SafeStorage::with_random_key();
        let elsewhere = trunkr_secrets::SafeStorage::with_random_key();
        let seal = trunkr_core::confirmed_commands::seal("cd /srv");
        let pane = ssh_pane(json!({"kind": "profile", "id": "web"}));
        let entries = [
            ("plain", json!("cd /srv"), false),
            ("sealed elsewhere", json!(elsewhere.encrypt_string(&seal).unwrap()), false),
            (
                "an Allow's seal",
                json!(here.encrypt_string("agentToolsAllowed.ssh_run").unwrap()),
                false,
            ),
            ("sealed here", json!(here.encrypt_string(&seal).unwrap()), true),
        ];
        for (what, entry, runs) in entries {
            let config = json!({"sshProfiles": ssh_profiles(),
                "settings": {"confirmedCommands": [entry]}});
            let start = repair(&config, Platform::current());
            let (_, at_start) = crate::config::confirmed_at_start(&start, Some(&here));
            let mut l = launcher(config, None);
            l.set_confirmed(&at_start);
            let launch = l.launch_pane(3, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
            let held = (!runs).then_some("cd /srv");
            assert_eq!(launch.held.as_deref(), held, "{what}");
            let mut g = launch.guards.expect("guards");
            assert!(!g.on_output("root@web.lan's password: ", 10).is_empty(), "{what}");
            let typed = g.on_output("\r\nroot@web:~# ", 20);
            let typed: Vec<&str> = typed.iter().map(|s| s.as_str()).collect();
            let want: &[&str] = if runs { &["cd /srv\r"] } else { &[] };
            assert_eq!(typed, want, "{what}");
        }
    }

    #[test]
    fn the_startup_waits_for_the_probe_only_for_a_stored_password() {
        let l = with_ssh();
        let profiles = profiles(&l);
        let stored = |target| super::has_stored_password(&ssh_pane(target), &profiles);
        assert!(stored(json!({"kind": "profile", "id": "web"})));
        assert!(!stored(json!({"kind": "profile", "id": "bad"})));
        assert!(!stored(json!({"kind": "profile", "id": "gone"})));
        assert!(!stored(json!({"kind": "config-host", "host": "web"})));
        assert!(!super::has_stored_password(&PaneLaunch::default(), &profiles));
    }

    #[test]
    fn a_jump_host_from_ssh_config_gets_no_screen_reading_answer() {
        let l = with_ssh();
        let pane = ssh_pane(json!({"kind": "profile", "id": "behind"}));
        let launch = l.launch_pane(1, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        let mut g = launch.guards.unwrap();
        // Armed (the profile names no hop), but the hop's prompt gets nothing.
        assert!(g.holds_password());
        assert!(g.on_output("root@bastion's password: ", 10).is_empty());
        assert!(!g.holds_password());
    }

    #[test]
    fn a_jump_host_profile_gets_no_screen_reading_answer() {
        let l = with_ssh();
        let pane = ssh_pane(json!({"kind": "profile", "id": "hop"}));
        let launch = l.launch_pane(1, &pane, &PaneLaunch::default(), &profiles(&l)).unwrap();
        assert!(!launch.guards.unwrap().holds_password());
        // An alias or a typed destination has no password to give at all.
        for target in [
            json!({"kind": "config-host", "host": "box"}),
            json!({"kind": "adhoc", "host": "h", "user": "u", "port": 2222}),
        ] {
            let launch = l.launch_pane(1, &ssh_pane(target), &PaneLaunch::default(), &[]).unwrap();
            assert!(launch.guards.unwrap().is_idle());
        }
    }

    #[test]
    fn a_target_that_does_not_connect_says_why_and_never_starts_a_shell() {
        let l = with_ssh();
        let refused = |target| {
            l.launch_pane(1, &ssh_pane(target), &PaneLaunch::default(), &profiles(&l))
                .err()
                .expect("refused")
        };
        assert!(
            refused(json!({"kind": "profile", "id": "gone"})).contains("no longer in Settings")
        );
        assert!(refused(json!({"kind": "profile", "id": "bad"})).contains("ssh would misread"));
        assert!(refused(json!({"kind": "adhoc", "host": "-x"})).starts_with("This SSH address"));
        assert!(refused(json!({"kind": "adhoc", "host": "h", "port": 0})).starts_with("This SSH"));
        assert!(refused(json!("box")).contains("no longer in Settings"));
    }

    #[test]
    fn every_ssh_pane_gets_a_session_id_once() {
        let mut local = PaneLaunch::default();
        assert_eq!(super::give_ssh_session(&mut local), None);
        let mut ssh = ssh_pane(json!({"kind": "config-host", "host": "box"}));
        let id = super::give_ssh_session(&mut ssh).expect("made");
        assert!(trunkr_core::ssh::is_valid_session_id(&id) && id.len() == 8, "{id}");
        assert_eq!(ssh.ssh_session.as_deref(), Some(id.as_str()));
        assert_eq!(super::give_ssh_session(&mut ssh), None);
    }
}
