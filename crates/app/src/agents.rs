//! Which coding agents are installed here (`trunkr_core::agents`). They are looked for on the
//! background executor, at the start and again when a list of them opens; nothing is ever run to
//! find out. And where they keep the user's own logins ([`system_homes`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use trunkr_config::paths::{home_dir, home_env, trunkr_homes};
use trunkr_core::agents::{AgentDef, installed};
use trunkr_pulse::accounts::SystemHomes;
use trunkr_ui::mono_ms;

/// How old the last look may be when a list of the agents opens.
const FRESH_MS: u64 = 60_000;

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
    let found = cx.background_executor().spawn(async { look_here() });
    cx.spawn(async move |cx| {
        let found = found.await;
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

/// The agent a new pane gets when none is named: `settings.defaultAgent` while it is installed,
/// else the first one that is.
pub fn default_agent(cx: &App) -> Option<&'static AgentDef> {
    let found = found(cx);
    let set = crate::config::setting_value(cx, "defaultAgent");
    let set = set.and_then(|id| found.iter().find(|(def, _)| id.as_str() == Some(def.id)));
    set.or(found.first()).map(|(def, _)| *def)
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

/// The agents on the `PATH` a pane's shell gets.
fn look_here() -> Vec<(&'static AgentDef, &'static str)> {
    let own = home_env().into_iter().find(|(key, _)| key == "PATH").and_then(|(_, path)| path);
    let path = own.or_else(trunkr_term::pane_path).unwrap_or_default();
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
                default_agent(cx).map(|def| def.id)
            })
        };
        assert_eq!(set("codex", &["claude", "codex"], cx), Some("codex"));
        assert_eq!(set("codex", &["claude", "goose"], cx), Some("claude"), "it is not here");
        assert_eq!(set("codex", &[], cx), None);
    }
}
