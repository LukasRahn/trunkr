//! Which coding agents are installed here (`trunkr_core::agents`). They are looked for on the
//! background executor, at the start and again when a list of them opens; nothing is ever run to
//! find out. And where they keep the user's own logins ([`system_homes`]).
//!
//! What their accounts' plans have left ([`Plans`]): which accounts are full, kept over a restart,
//! and what Codex says that its accounts have used. Each of its turns in a pane tells that at its end
//! ([`codex_told`]). Where a list shows its accounts it is asked: `codex app-server` runs for a moment
//! with an account's folder and answers two questions, no turn. It signs in with its own login; the
//! app sees no token. Never as a pane starts: two that renew one login at once can lose it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::TryRecvError;
use gpui::{App, Global};
use trunkr_config::paths::{home_dir, home_env, trunkr_homes};
use trunkr_core::agent_tools::{HELPER_VAR, SOCK_VAR, TOKEN_VAR};
use trunkr_core::agents::{AgentDef, installed, usual_folders};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::names;
use trunkr_core::shell::find_in_path;
use trunkr_process::{Io, Launch, spawn};
use trunkr_pulse::Agent;
use trunkr_pulse::accounts::{SystemHomes, Usage, Vars};
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::codex;
use trunkr_pulse::codex::plan::{self, Answer, Used};
use trunkr_pulse::failover::{self, Candidate, Mark, Marks, Memory, Pending, Promise, Room};
use trunkr_pulse::handoff::HandOver;
use trunkr_pulse::hooks::{PULSE_ARG, USAGE_ARG};
use trunkr_pulse::limits::Hit;
use trunkr_ui::mono_ms;

/// How old the last look may be when a list of the agents opens, and what Codex said.
const FRESH_MS: u64 = 60_000;
/// How long Codex may take to say what an account has used.
const CODEX_WAIT: Duration = Duration::from_secs(8);
/// The same for the helper that asks about one of Claude Code's: it gives up by itself before.
const CLAUDE_WAIT: Duration = Duration::from_secs(10);

/// What the last look found: each agent with the command that starts it, in the catalog's order.
#[derive(Default)]
pub struct Agents {
    pub found: Vec<(&'static AgentDef, &'static str)>,
    /// When that was ([`mono_ms`]); `None`: the first look still runs.
    pub looked_at: Option<u64>,
}

impl Global for Agents {}

/// The agents the last look found, none before the first one ended.
pub fn found(cx: &App) -> &[(&'static AgentDef, &'static str)] {
    cx.try_global::<Agents>().map_or(&[], |agents| &agents.found)
}

/// Looks for the agents again; what it finds takes the place of the last look's.
pub fn look(cx: &mut App) {
    cx.default_global::<Agents>();
    let look = cx.background_executor().spawn(async { look_here() });
    cx.spawn(async move |cx| {
        let found = look.await;
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(mono_ms()) }));
    })
    .detach();
}

/// [`look`], unless the last one is fresh or the first still runs: for a list that opens, which
/// shows what is known and does not wait.
pub fn look_if_old(cx: &mut App) {
    let looked_at = cx.try_global::<Agents>().and_then(|agents| agents.looked_at);
    if looked_at.is_some_and(|at| mono_ms().saturating_sub(at) >= FRESH_MS) {
        look(cx);
    }
}

/// The look for them is over and found none here.
pub fn none_here(cx: &App) -> bool {
    to_start(cx).is_some_and(|all| all.is_empty())
}

/// While none is here one may have been installed meanwhile, in a browser or in a terminal: looks
/// again, which costs nobody who has one anything. A test has the agents it names.
pub fn look_for_one(cx: &mut App) {
    if !cfg!(test) && none_here(cx) {
        look(cx);
    }
}

/// The agent a new pane gets when none is named: `settings.defaultAgent` while it is installed,
/// else the first one that is.
pub fn default_agent(cx: &App) -> Option<&'static AgentDef> {
    let found = found(cx);
    let set = crate::config::setting_value(cx, "defaultAgent");
    let set = set.and_then(|id| found.iter().find(|(def, _)| id.as_str() == Some(def.id)));
    set.or(found.first()).map(|(def, _)| *def)
}

/// `agents` with the default one in front, for a list a new agent is started from; `id` says which
/// each is.
pub fn default_first<T>(mut agents: Vec<T>, id: impl Fn(&T) -> &'static str, cx: &App) -> Vec<T> {
    let first = default_agent(cx).map(|def| def.id);
    agents.sort_by_key(|agent| Some(id(agent)) != first);
    agents
}

/// The agents a new one can be started of here, the default one in front; `None` while the first look
/// for them still runs.
pub fn to_start(cx: &App) -> Option<Vec<&'static AgentDef>> {
    let looked = cx.try_global::<Agents>().is_some_and(|agents| agents.looked_at.is_some());
    let all = found(cx).iter().map(|(def, _)| *def).collect();
    looked.then(|| default_first(all, |def| def.id, cx))
}

/// Where the agents keep what is no account's ("System"), as a pane of this run finds it.
pub fn system_homes() -> SystemHomes {
    let own = home_env();
    let var = |key: &str| match own.iter().find(|(name, _)| name == key) {
        Some((_, value)) => value.clone(),
        None => std::env::var(key).ok(),
    };
    SystemHomes::of(&home_dir().unwrap_or_default(), &trunkr_homes(), var)
}

/// The `PATH` a pane's shell gets.
fn pane_path() -> String {
    let own = home_env().into_iter().find(|(key, _)| key == "PATH").and_then(|(_, path)| path);
    own.or_else(trunkr_term::pane_path).unwrap_or_default()
}

/// [`pane_path`], with the folders that count for [`installed`]: an app started from the desktop has
/// a shorter one.
fn whole_path() -> String {
    let mut path = pane_path();
    if !cfg!(windows) {
        let home = home_dir().unwrap_or_default();
        for dir in usual_folders(&home.to_string_lossy()) {
            path = format!("{path}:{}", dir.display());
        }
    }
    path
}

/// Where a program is looked for that is no agent: [`pane_path`], which has what was installed while
/// this app runs, then the app's own.
pub(crate) fn search_path() -> String {
    let own = std::env::var("PATH").unwrap_or_default();
    let sep = if cfg!(windows) { ';' } else { ':' };
    format!("{}{sep}{own}", pane_path())
}

fn on_whole_path(program: &str) -> Option<PathBuf> {
    let exts = Some(".EXE;.CMD");
    find_in_path(program, &whole_path(), exts, cfg!(windows), trunkr_term::is_program)
}

/// The agents on the `PATH` a pane's shell gets.
fn look_here() -> Vec<(&'static AgentDef, &'static str)> {
    let path = pane_path();
    let home = home_dir().unwrap_or_default();
    // Some 60 names in each folder: one that is not there, a network drive out of reach above
    // all, is asked for once.
    let folders = std::cell::RefCell::new(HashMap::<PathBuf, bool>::new());
    let there = |file: &Path| {
        let Some(folder) = file.parent() else { return false };
        let known = folders.borrow().get(folder).copied();
        let folder_there = known.unwrap_or_else(|| {
            let there = folder.is_dir();
            folders.borrow_mut().insert(folder.to_path_buf(), there);
            there
        });
        folder_there && trunkr_term::is_program(file)
    };
    installed(&path, &home.to_string_lossy(), cfg!(windows), there)
}

/// What is known of the accounts' plans, by `trunkr_pulse::accounts::account_key`.
#[derive(Default)]
pub struct Plans {
    /// The full ones, the hits that were dealt with, and the switches under way.
    memory: Memory,
    /// Where that is kept; `None`: only for this run.
    file: Option<PathBuf>,
    codex: HashMap<String, Asked>,
    /// What the other agents wrote down of their accounts' plans, as it was last read.
    read: HashMap<String, Usage>,
    /// Every agent's accounts as they were last looked at, without whose login each is.
    accounts: HashMap<&'static str, Vec<Candidate>>,
    /// The agents whose accounts are all full, as the user was told: until when (ms) that holds, and
    /// when the first has room again, if anybody knows.
    all_full: HashMap<&'static str, (u64, Option<u64>)>,
}

impl Global for Plans {}

/// A question to Codex about one of its accounts.
#[derive(Default)]
struct Asked {
    /// When ([`mono_ms`]).
    at: u64,
    /// The answer is still to come.
    waits: bool,
    /// What it said last.
    used: Option<Used>,
}

/// The full accounts as this device's last run left them; from here on they are kept there.
pub fn remember_plans(cx: &mut App) {
    let Some(file) = crate::config::data_dir(cx).map(|dir| dir.join(failover::FILE)) else {
        return;
    };
    let memory = Memory::read(&file, epoch_now_ms());
    cx.set_global(Plans { memory, file: Some(file), ..Plans::default() });
}

/// The mark on account `key` while it is full.
pub fn full(key: &str, cx: &App) -> Option<Mark> {
    cx.try_global::<Plans>()?.memory.marks.of(key, epoch_now_ms()).cloned()
}

/// The full accounts.
pub fn marks(cx: &App) -> Marks {
    cx.try_global::<Plans>().map(|plans| plans.memory.marks.clone()).unwrap_or_default()
}

/// The plans of `agent`'s `accounts`, which are all it has, were read just now. Codex' are not
/// kept: it is asked ([`ask_codex`]).
pub fn plans_read(agent: Agent, accounts: &[Candidate], cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    let kept = accounts.iter().map(|of| Candidate { identity: None, ..of.clone() });
    plans.accounts.insert(agent.name(), kept.collect());
    if agent == Agent::Codex {
        return;
    }
    for Candidate { key, usage, .. } in accounts {
        match usage {
            Some(usage) => drop(plans.read.insert(key.clone(), usage.clone())),
            None => drop(plans.read.remove(key)),
        }
    }
}

/// Every account of `agent` as it was last looked at, with what is known of its plan by now.
pub fn accounts_known(agent: &str, cx: &App) -> Vec<Candidate> {
    let known = cx.try_global::<Plans>().and_then(|plans| plans.accounts.get(agent));
    let now = |of: &Candidate| Candidate { usage: usage_of(&of.key, cx).cloned(), ..of.clone() };
    known.into_iter().flatten().map(now).collect()
}

/// The key of `agent`'s account with the most room, as far as is known here.
pub fn roomiest(agent: &str, cx: &App) -> Option<String> {
    let mut all = accounts_known(agent, cx);
    let at = failover::roomiest(&all, &marks(cx), epoch_now_ms())?;
    Some(all.swap_remove(at).key)
}

/// The last reading of account `key`'s plan, whoever took it.
pub fn usage_of<'a>(key: &str, cx: &'a App) -> Option<&'a Usage> {
    let codex = codex_used(key, cx).0.and_then(|used| used.usage.as_ref());
    codex.or_else(|| cx.try_global::<Plans>()?.read.get(key))
}

/// What is left of account `key`'s plan as far as it is known; `meter`: a limit of one model that
/// counts too.
pub fn room(key: &str, meter: Option<&str>, cx: &App) -> Option<Room> {
    let plans = cx.try_global::<Plans>()?;
    Room::of(key, usage_of(key, cx), &plans.memory.marks, meter, epoch_now_ms())
}

/// Whether `hit` was dealt with before.
pub fn knows_hit(hit: &Hit, cx: &App) -> bool {
    cx.try_global::<Plans>().is_some_and(|plans| plans.memory.knows(hit))
}

/// Account `key` met `hit` now.
pub fn met_limit(key: &str, hit: &Hit, cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    plans.memory.take(key, hit, epoch_now_ms());
    plans.save();
}

/// An agent on account `key` finished a turn that began at `began` (ms) without an error: the
/// account has room again.
pub fn finished_turn(key: &str, began: u64, cx: &mut App) {
    // Nearly every turn: nothing is full, and nobody is told anything.
    if full(key, cx).is_none() {
        return;
    }
    let plans = cx.default_global::<Plans>();
    if plans.memory.worked(key, began) {
        plans.all_full.clear();
        plans.save();
    }
}

/// Every account of `agent` is full, `until` one of them may have room again, the `first` one if
/// anybody knows: whether that is news, as it is once, however many panes meet it.
pub fn all_full(agent: &'static str, first: Option<u64>, until: u64, cx: &mut App) -> bool {
    let told = &mut cx.default_global::<Plans>().all_full;
    let news = told.get(agent).is_none_or(|(until, _)| *until <= epoch_now_ms());
    if news {
        told.insert(agent, (until, first));
    }
    news
}

/// While every account of `agent` is full: when the first has room again, if anybody knows.
pub fn first_room(agent: &str, cx: &App) -> Option<Option<u64>> {
    let told = cx.try_global::<Plans>()?.all_full.get(agent)?;
    (told.0 > epoch_now_ms()).then_some(told.1)
}

/// `switch` is announced in its pane. It is kept until it is through, or off.
pub fn announce_switch(switch: Pending, cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    plans.all_full.remove(switch.thread.agent.name());
    plans.memory.announce(switch);
    plans.save();
}

/// The switch of `thread` is through, or off.
pub fn settle_switch(thread: &Thread, cx: &mut App) {
    // Nearly every pane that closes: it has none.
    if !announced_switches(cx).iter().any(|switch| switch.thread == *thread) {
        return;
    }
    let plans = cx.default_global::<Plans>();
    plans.memory.settle(thread);
    plans.save();
}

/// The switches that are announced.
pub fn announced_switches(cx: &App) -> &[Pending] {
    cx.try_global::<Plans>().map_or(&[], |plans| plans.memory.pending())
}

/// The user said that an agent goes on once its limit is over. It is kept until it did, or is told
/// otherwise.
pub fn promise(promise: Promise, cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    plans.memory.promise(promise);
    plans.save();
}

/// The promise to `thread` is kept, or off.
pub fn unpromise(thread: &Thread, cx: &mut App) {
    if promises(cx).iter().any(|promise| promise.waits.thread == *thread) {
        let plans = cx.default_global::<Plans>();
        plans.memory.unpromise(thread);
        plans.save();
    }
}

/// Who goes on by itself later.
pub fn promises(cx: &App) -> &[Promise] {
    cx.try_global::<Plans>().map_or(&[], |plans| plans.memory.promises())
}

/// A conversation is on its way to another agent. It is kept until that one opens, or nobody does.
pub fn hand_over(it: HandOver, cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    plans.memory.hand_over(it);
    plans.save();
}

/// Whoever goes on where `thread` was opens now, or nobody does: the next run starts none.
pub fn handed_over(thread: &Thread, cx: &mut App) {
    if hand_overs(cx).iter().any(|it| it.thread == *thread) {
        let plans = cx.default_global::<Plans>();
        plans.memory.handed_over(thread);
        plans.save();
    }
}

/// The conversations on their way to another agent.
pub fn hand_overs(cx: &App) -> &[HandOver] {
    cx.try_global::<Plans>().map_or(&[], |plans| plans.memory.hand_overs())
}

impl Plans {
    /// A few hundred bytes, once per hit.
    fn save(&self) {
        let Some(file) = &self.file else { return };
        if let Err(e) = self.memory.write(file) {
            log::warn!("the full accounts are not saved: {e}");
        }
    }
}

/// What Codex said that its account `key` has used, and whether a first answer is still to come.
pub fn codex_used<'a>(key: &str, cx: &'a App) -> (Option<&'a Used>, bool) {
    let asked = cx.try_global::<Plans>().and_then(|plans| plans.codex.get(key));
    asked.map_or((None, false), |asked| (asked.used.as_ref(), asked.waits && asked.used.is_none()))
}

/// A turn on Codex's account `key` ended, and says what that has `used` by now.
pub fn codex_told(key: &str, used: Used, cx: &mut App) {
    let known = &mut cx.default_global::<Plans>().codex.entry(key.to_owned()).or_default().used;
    let plan = used.plan.or_else(|| known.take()?.plan);
    *known = Some(Used { plan, usage: used.usage });
}

/// Whether Codex still has to answer about one of `keys`.
pub fn codex_answers(keys: &[String], cx: &App) -> bool {
    let asked = cx.try_global::<Plans>().map(|plans| &plans.codex);
    asked
        .is_some_and(|codex| keys.iter().any(|key| codex.get(key).is_some_and(|asked| asked.waits)))
}

/// Asks Codex what `accounts` (each its key and its folder) have used, all at once; not one that
/// was asked within the last minute. Without an answer what was known stays.
pub fn ask_codex(accounts: Vec<(String, PathBuf)>, cx: &mut App) {
    for (key, folder) in accounts {
        let now = mono_ms();
        let asked = cx.default_global::<Plans>().codex.entry(key.clone()).or_default();
        if asked.waits || asked.at != 0 && now.saturating_sub(asked.at) < FRESH_MS {
            continue;
        }
        (asked.at, asked.waits) = (now, true);
        // A thread of its own: it waits for as long as Codex takes.
        let (tx, rx) = async_channel::bounded(1);
        let ask = move || drop(tx.send_blocking(ask_codex_here(&folder)));
        if let Err(e) = thread::Builder::new().name("codex-plan".into()).spawn(ask) {
            log::warn!("codex: not asked for its plan: {e}");
        }
        cx.spawn(async move |cx| {
            let used = rx.recv().await.ok().flatten();
            cx.update_global::<Plans, _>(|plans, _| {
                let Some(asked) = plans.codex.get_mut(&key) else { return };
                asked.waits = false;
                asked.used = used.or(asked.used.take());
            });
        })
        .detach();
    }
}

/// The environment of an agent's program that runs in no pane, before its account's.
fn alone() -> Vars {
    let mut env = home_env();
    // Never the way into the Trunkr this app was started from.
    let ways_in = [HELPER_VAR, SOCK_VAR, TOKEN_VAR].into_iter().chain(names::OLD_VARS);
    env.extend(ways_in.map(|key| (key.to_owned(), None)));
    // From npm it is a script that looks for `node` there.
    env.push(("PATH".to_owned(), Some(whole_path())));
    env
}

/// The Claude Code installed here, to run in no pane, and its environment with `account`'s
/// ([`crate::launch::Launcher::account_vars`]). `None`: there is none.
pub fn claude_alone(account: Vars) -> Option<(PathBuf, Vars)> {
    // The one on this PC is the user's, and a test starts nothing of theirs.
    if cfg!(test) {
        return None;
    }
    let mut env = alone();
    env.extend(account);
    Some((on_whole_path("claude")?, env))
}

/// The agent's program `command`, to sign in with in no pane, and its environment with `account`'s.
pub fn run_alone(command: &str, account: Vars) -> Option<(PathBuf, Vars)> {
    // A test starts nothing of the user's.
    if cfg!(test) {
        return None;
    }
    let mut env = alone();
    env.extend(account);
    Some((on_whole_path(command)?, env))
}

/// The program of an agent that shows as a chat, and its environment: that of its pane, but for what
/// ties a terminal to the app's hook, which would speak for the chat a second time. `None`: it is
/// not installed.
pub fn for_chat(start: &trunkr_chat::command::Start, pane: Vars) -> Option<(PathBuf, Vars)> {
    // A test starts nothing of the user's.
    if cfg!(test) {
        return None;
    }
    let mut env = pane;
    let hooks =
        [names::PANE_ID_VAR, names::QUEUE_DIR_VAR, names::USAGE_VAR, names::FILE_MENTIONS_VAR];
    env.retain(|(key, _)| !hooks.contains(&key.as_str()));
    env.extend(hooks.map(|key| (key.to_owned(), None)));
    if !env.iter().any(|(key, path)| key == "PATH" && path.is_some()) {
        env.push(("PATH".to_owned(), Some(whole_path())));
    }
    env.extend(start.env.iter().map(|(key, value)| ((*key).to_owned(), Some((*value).to_owned()))));
    Some((on_whole_path(&start.command)?, env))
}

/// What the Codex installed here says that the account in `folder` has used. Blocks for up to
/// [`CODEX_WAIT`]; what it started has ended by then.
fn ask_codex_here(folder: &Path) -> Option<Used> {
    // A test asks nobody: the Codex on this PC is the user's.
    if cfg!(test) {
        return None;
    }
    let program = on_whole_path("codex")?;
    let mut env = alone();
    env.push((codex::HOME_VAR.to_owned(), Some(folder.to_string_lossy().into_owned())));
    let launch = Launch { program, args: plan::ARGS.map(str::to_owned).to_vec() };
    let codex = match spawn(&launch, folder, &env) {
        Ok(codex) => codex,
        Err(e) => {
            log::info!("codex: no word on its plan, it did not start: {e}");
            return None;
        }
    };
    codex.send(plan::hello(crate::updates::VERSION));
    let until = Instant::now() + CODEX_WAIT;
    // Its lines as they come. Dropping `codex` ends all it started.
    while Instant::now() < until {
        match codex.events.try_recv() {
            Ok(Io::Line(line)) => match plan::answer(&line, epoch_now_ms() as f64) {
                Answer::Ready(lines) => lines.into_iter().for_each(|line| codex.send(line)),
                Answer::Used(used) => return Some(used),
                Answer::Refused => return None,
                Answer::Other => {}
            },
            Ok(Io::Exited(_)) | Err(TryRecvError::Closed) => return None,
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
        }
    }
    log::info!("codex: no word on its plan in time");
    None
}

/// Has the helper ask what Claude Code's account in `folder` has used, as it does around each turn:
/// it signs in with what lies there, the app sees no token, and the answer lands in the account's
/// folder. Blocks for up to [`CLAUDE_WAIT`].
pub fn ask_claude_here(folder: &Path) {
    // Never for a test's or a trial run's made-up accounts: it goes to the real server.
    if cfg!(test) || trunkr_config::paths::replaced_home().is_some() {
        return;
    }
    let Some(program) = trunkr_askpass::service::app_helper() else { return };
    let mut env = alone();
    let key = |name: &str, value: Option<String>| (name.to_owned(), value);
    env.push(key("CLAUDE_CONFIG_DIR", Some(folder.to_string_lossy().into_owned())));
    env.push(key("ANTHROPIC_API_KEY", None));
    let launch = Launch { program, args: vec![PULSE_ARG.to_owned(), USAGE_ARG.to_owned()] };
    let asks = match spawn(&launch, folder, &env) {
        Ok(asks) => asks,
        Err(e) => return log::info!("claude: not asked for its plan: {e}"),
    };
    let until = Instant::now() + CLAUDE_WAIT;
    while Instant::now() < until {
        match asks.events.try_recv() {
            Ok(Io::Exited(_)) | Err(TryRecvError::Closed) => return,
            Ok(Io::Line(_)) => {}
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// As if Codex had said that account `key` has used `used`; `None`: it is still asked.
#[cfg(test)]
pub fn codex_says(key: &str, used: Option<Used>, cx: &mut App) {
    let asked = Asked { at: mono_ms(), waits: used.is_none(), used };
    cx.default_global::<Plans>().codex.insert(key.to_owned(), asked);
}

/// As if the app had started again: what it keeps for one run only is gone.
#[cfg(test)]
pub fn plans_restart(cx: &mut App) {
    let plans = cx.default_global::<Plans>();
    *plans = Plans { memory: std::mem::take(&mut plans.memory), ..Plans::default() };
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use trunkr_core::agents::find;

    #[gpui::test]
    fn the_default_agent_is_the_set_one_while_it_is_installed(cx: &mut TestAppContext) {
        let platform = trunkr_config::repair::Platform::current();
        let set = |id: &str, found: &[&str], cx: &mut TestAppContext| {
            let mut file = trunkr_config::store::ConfigFile::detached(platform);
            file.config.insert("settings".into(), json!({"defaultAgent": id}));
            let found = found.iter().filter_map(|id| find(id));
            let found = found.map(|def| (def, def.commands[0])).collect();
            cx.update(|cx| {
                cx.set_global(crate::config::AppConfig(file));
                cx.set_global(Agents { found, looked_at: Some(0) });
                let first = to_start(cx).unwrap().first().map(|def| def.id);
                assert_eq!(first, default_agent(cx).map(|def| def.id), "a list begins with it");
                first
            })
        };
        assert_eq!(set("codex", &["claude", "codex"], cx), Some("codex"));
        assert_eq!(set("codex", &["claude", "goose"], cx), Some("claude"), "it is not here");
        assert_eq!(set("codex", &[], cx), None);
    }
}
