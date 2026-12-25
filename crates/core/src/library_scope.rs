//! Which agents and which projects get an entry of the Library: a server, a skill or a plugin
//! ([`crate::mcp_library`], [`crate::library_items`]). UI-free. The scope stays on the entry in
//! the config, and so on this device: it names folders and agents that are only here.
//!
//! A project is named by **all** of its saved entries' ids and matches when **any** of them is in
//! the list: its first entry, whose id it goes by, may be removed or reordered, and a server
//! switched off for a project must not come back on with that.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

const AGENTS_OFF: &str = "agentsOff";
/// The key a scope's projects are at. An entry without it is every project's.
pub(crate) const PROJECTS: &str = "projects";

/// Which agents and which projects get an entry; the default is all of both.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Scope {
    /// The agents that do not get it, by their id (`claude`, `codex`, `opencode`).
    pub agents_off: BTreeSet<String>,
    pub projects: ForProjects,
}

/// The projects that get an entry. An id of no project here is kept and changes nothing: the
/// project may still arrive with a sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForProjects {
    /// Every one but these; a project added later gets it too.
    AllBut(BTreeSet<String>),
    /// These alone.
    Only(BTreeSet<String>),
}

impl Default for ForProjects {
    fn default() -> ForProjects {
        ForProjects::AllBut(BTreeSet::new())
    }
}

/// The texts of the list `v`; `None` for anything else.
fn ids(v: &Value) -> Option<BTreeSet<String>> {
    v.as_array()?.iter().map(|id| id.as_str().map(str::to_owned)).collect()
}

fn projects_of(v: &Value) -> Option<ForProjects> {
    let map = v.as_object().filter(|map| map.len() == 1)?;
    match (map.get("but"), map.get("only")) {
        (Some(but), None) => ids(but).map(ForProjects::AllBut),
        (None, Some(only)) => ids(only).map(ForProjects::Only),
        _ => None,
    }
}

impl Scope {
    /// The scope the config's `entry` carries. One that is damaged reaches no project.
    pub fn from_json(entry: &Value) -> Scope {
        let nowhere = || ForProjects::Only(BTreeSet::new());
        let projects = match entry.get(PROJECTS) {
            None => ForProjects::default(),
            Some(v) => projects_of(v).unwrap_or_else(nowhere),
        };
        match entry.get(AGENTS_OFF).map(ids) {
            None => Scope { agents_off: BTreeSet::new(), projects },
            Some(Some(agents_off)) => Scope { agents_off, projects },
            // Which agents were off is not to be read any more.
            Some(None) => Scope { agents_off: BTreeSet::new(), projects: nowhere() },
        }
    }

    /// Writes the scope into `entry`; nothing where it is everyone's.
    pub fn put(&self, entry: &mut Map<String, Value>) {
        if !self.agents_off.is_empty() {
            entry.insert(AGENTS_OFF.into(), json!(self.agents_off));
        }
        let projects = match &self.projects {
            ForProjects::AllBut(but) if but.is_empty() => return,
            ForProjects::AllBut(but) => json!({"but": but}),
            ForProjects::Only(only) => json!({"only": only}),
        };
        entry.insert(PROJECTS.into(), projects);
    }

    /// Whether a project gets it, by all its entries' ids; none: a tab outside every project,
    /// which gets what is not for some projects alone.
    pub fn in_project(&self, project: &[String]) -> bool {
        let listed = |ids: &BTreeSet<String>| project.iter().any(|id| ids.contains(id));
        match &self.projects {
            ForProjects::AllBut(but) => !listed(but),
            ForProjects::Only(only) => listed(only),
        }
    }

    /// Gives it to a project or takes it from it, by all its entries' ids.
    pub fn set_project(&mut self, project: &[String], on: bool) {
        let (ids, listed) = match &mut self.projects {
            ForProjects::AllBut(but) => (but, !on),
            ForProjects::Only(only) => (only, on),
        };
        if listed {
            ids.extend(project.iter().cloned());
        } else {
            ids.retain(|id| !project.contains(id));
        }
    }

    pub fn for_agent(&self, agent: &str) -> bool {
        !self.agents_off.contains(agent)
    }

    pub fn set_agent(&mut self, agent: &str, on: bool) {
        if on {
            self.agents_off.remove(agent);
        } else {
            self.agents_off.insert(agent.to_owned());
        }
    }

    /// What of `agents` (id and name) and of the projects gets it, in a few words; `None`: all of
    /// both. `project`: the project an entry's id belongs to, so that one with several entries
    /// counts once and one that is not here not at all.
    pub fn line(
        &self,
        agents: &[(&str, &str)],
        project: impl Fn(&str) -> Option<String>,
    ) -> Option<String> {
        let on: Vec<&str> =
            agents.iter().filter(|(id, _)| self.for_agent(id)).map(|(_, name)| *name).collect();
        let agents = match on.len() {
            0 => Some("No agent".to_owned()),
            n if n == agents.len() => None,
            _ => Some(on.join(", ")),
        };
        let count = |ids: &BTreeSet<String>| {
            let here: BTreeSet<String> = ids.iter().filter_map(|id| project(id)).collect();
            here.len()
        };
        let projects = |n: usize| if n == 1 { "1 project".into() } else { format!("{n} projects") };
        let projects = match &self.projects {
            ForProjects::AllBut(but) => {
                Some(count(but)).filter(|n| *n > 0).map(|n| format!("All but {}", projects(n)))
            }
            ForProjects::Only(only) => Some(match count(only) {
                0 => "No project".to_owned(),
                n => projects(n),
            }),
        };
        let parts: Vec<String> = agents.into_iter().chain(projects).collect();
        (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_scope_comes_back_as_it_was_written_and_everything_writes_nothing() {
        let round = |scope: &Scope| {
            let mut entry = Map::new();
            scope.put(&mut entry);
            Scope::from_json(&Value::Object(entry))
        };
        let but = ForProjects::AllBut(set(&["a", "b"]));
        for scope in [
            Scope::default(),
            Scope { agents_off: set(&["codex"]), projects: but },
            Scope { agents_off: set(&[]), projects: ForProjects::Only(set(&["a"])) },
            Scope { agents_off: set(&[]), projects: ForProjects::Only(set(&[])) },
        ] {
            assert_eq!(round(&scope), scope);
        }
        let mut entry = Map::new();
        Scope::default().put(&mut entry);
        assert!(entry.is_empty());
    }

    #[test]
    fn a_damaged_scope_reaches_nothing() {
        for entry in [
            json!({"projects": null}),
            json!({"projects": "all"}),
            json!({"projects": ["a"]}),
            json!({"projects": {}}),
            json!({"projects": {"but": "a"}}),
            json!({"projects": {"but": ["a", 7]}}),
            json!({"projects": {"but": ["a"], "only": ["a"]}}),
            json!({"projects": {"only": ["a"], "note": 1}}),
            json!({"agentsOff": "codex"}),
            json!({"agentsOff": "codex", "projects": {"only": ["a"]}}),
        ] {
            let scope = Scope::from_json(&entry);
            assert!(!scope.in_project(&[]), "{entry}");
            assert!(!scope.in_project(&list(&["a"])), "{entry}");
        }
    }

    #[test]
    fn a_project_is_meant_by_any_of_its_ids() {
        let but = Scope { projects: ForProjects::AllBut(set(&["b"])), ..Scope::default() };
        let only = Scope { projects: ForProjects::Only(set(&["b"])), ..Scope::default() };
        let of = |ids: &[&str]| (but.in_project(&list(ids)), only.in_project(&list(ids)));
        assert_eq!(of(&["a", "b"]), (false, true), "its second entry is listed");
        assert_eq!(of(&["c"]), (true, false));
        assert_eq!(of(&[]), (true, false), "a tab outside every project");
    }

    #[test]
    fn a_tick_writes_and_removes_all_ids_of_the_project() {
        let shop = list(&["shop", "shop-agents"]);
        let mut scope = Scope::default();
        scope.set_project(&shop, false);
        assert_eq!(scope.projects, ForProjects::AllBut(set(&["shop", "shop-agents"])));
        scope.set_project(&shop, true);
        assert_eq!(scope, Scope::default());
        scope.projects = ForProjects::Only(set(&["gone"]));
        scope.set_project(&shop, true);
        assert_eq!(scope.projects, ForProjects::Only(set(&["gone", "shop", "shop-agents"])));
        scope.set_project(&shop, false);
        assert_eq!(scope.projects, ForProjects::Only(set(&["gone"])), "one not here stays");
    }

    #[test]
    fn a_line_says_only_what_is_narrower_than_everything() {
        let agents = [("claude", "Claude Code"), ("codex", "Codex"), ("opencode", "OpenCode")];
        let project = |id: &str| match id {
            "shop" | "shop-agents" => Some("shop".to_owned()),
            "docs" => Some("docs".to_owned()),
            _ => None,
        };
        let line = |off: &[&str], projects| {
            Scope { agents_off: set(off), projects }.line(&agents, project)
        };
        let all = |ids: &[&str]| ForProjects::AllBut(set(ids));
        let only = |ids: &[&str]| ForProjects::Only(set(ids));
        assert_eq!(line(&[], all(&[])), None);
        assert_eq!(line(&["gemini"], all(&["gone"])), None, "neither is here");
        assert_eq!(line(&["codex"], all(&[])).as_deref(), Some("Claude Code, OpenCode"));
        assert_eq!(line(&["claude", "codex", "opencode"], all(&[])).as_deref(), Some("No agent"));
        assert_eq!(line(&[], all(&["shop", "shop-agents"])).as_deref(), Some("All but 1 project"));
        assert_eq!(line(&[], only(&["shop", "docs"])).as_deref(), Some("2 projects"));
        assert_eq!(line(&[], only(&["gone"])).as_deref(), Some("No project"));
        assert_eq!(
            line(&["codex", "opencode"], only(&["shop", "shop-agents"])).as_deref(),
            Some("Claude Code \u{b7} 1 project")
        );
    }
}
