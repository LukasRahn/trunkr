//! What a project is called, and what its saved tabs are. A project goes by the name of its first
//! entry, which can be a saved tab of its own: once the two are called differently, the entry has
//! the project's name in a field beside its own ([`PROJECT_NAME`]). A version that does not know
//! the field shows such a project by the tab's name.

use serde_json::Value;

use super::{Config, entry_folder, free_name, groups, is_bare, text};
use crate::home::same_path;
use crate::workspaces::map_one;

/// The name of the project that saved entry leads, where that is not the entry's own.
pub(crate) const PROJECT_NAME: &str = "projectName";

/// What the project that saved entry `w` leads is called.
pub fn project_name(w: &Value) -> &str {
    text(w, PROJECT_NAME).or_else(|| text(w, "name")).unwrap_or_default()
}

/// Every name in use, an entry's and its project's, without those of entry `except`.
pub fn names(config: &Config, except: Option<&str>) -> Vec<String> {
    let list = config.get("workspaces").and_then(Value::as_array).into_iter().flatten();
    let others = list.filter(|w| except.is_none_or(|id| text(w, "id") != Some(id)));
    let both = |w: &Value| {
        let project = text(w, PROJECT_NAME).map(str::to_owned);
        std::iter::once(text(w, "name").unwrap_or_default().to_owned()).chain(project)
    };
    others.flat_map(both).collect()
}

/// `name` for `w`'s project, noted only where the entry goes by another one.
fn set_project_name(w: &mut serde_json::Map<String, Value>, name: Value) {
    if w.get("name") == Some(&name) {
        w.shift_remove(PROJECT_NAME);
    } else {
        w.insert(PROJECT_NAME.into(), name);
    }
}

/// Saved tab `id` is called `name`, and nothing else is: the project it `leads` keeps the name it
/// has.
pub fn rename_tab(config: &Config, id: &str, name: &str, leads: bool) -> Config {
    map_one(config, id, |w| {
        let project = w.get(PROJECT_NAME).or_else(|| w.get("name")).cloned();
        w.insert("name".into(), name.trim().into());
        if let Some(project) = project.filter(|_| leads) {
            set_project_name(w, project);
        }
    })
}

/// The project that entry `id` leads is called `name`. The entry keeps its own name where it is a
/// saved tab too.
pub fn rename_project(config: &Config, id: &str, name: &str) -> Config {
    map_one(config, id, |w| {
        let name = Value::from(name.trim());
        if is_bare(&Value::Object(w.clone())) {
            w.insert("name".into(), name.clone());
        }
        set_project_name(w, name);
    })
}

/// New saved tab `entry` in `folder`: where it makes a project of that, the project is called as the
/// folder is. Not in the home folder, where every entry stands by itself.
pub fn named_by_folder(
    config: &Config,
    entry: &Value,
    folder: &str,
    home: &str,
    windows: bool,
) -> Value {
    let mut entry = entry.clone();
    if !leads_new(config, folder, home, windows) {
        return entry;
    }
    let taken = names(config, None);
    let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
    let name = free_name(&folder_name(folder), &taken);
    if let Some(w) = entry.as_object_mut() {
        set_project_name(w, name.into());
    }
    entry
}

/// Whether an entry on `folder` makes a project of it: none is there yet, and it can hold one.
pub fn leads_new(config: &Config, folder: &str, home: &str, windows: bool) -> bool {
    let mut list = config.get("workspaces").and_then(Value::as_array).into_iter().flatten();
    groups(folder, home, windows)
        && !list.any(|w| same_path(&entry_folder(config, w), folder, windows))
}

/// What a project on `folder` is called; a drive has no name of its own.
pub fn folder_name(folder: &str) -> String {
    let on_server = crate::server_place::ServerPlace::of_text(folder).map(|there| there.folder);
    let folder = on_server.as_deref().unwrap_or(folder);
    let last = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next();
    match last {
        Some(name) if !name.is_empty() && !name.ends_with(':') => name.to_owned(),
        _ => folder.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(entries: Value) -> Config {
        let config = json!({"workspaces": entries});
        config.as_object().unwrap().clone()
    }

    fn called(config: &Config) -> Vec<(&str, &str)> {
        let list = config["workspaces"].as_array().unwrap();
        list.iter().map(|w| (project_name(w), text(w, "name").unwrap())).collect()
    }

    /// WHEN the saved tab a project was named after gets a name THEN the project keeps its own, and
    /// the other way round; called alike again, there is one name.
    #[test]
    fn a_project_and_its_first_saved_tab_have_names_of_their_own() {
        let tab =
            json!({"id": "a", "name": "Shop", "rootCwd": "/shop", "startCommand": "npm start"});
        let old = config(json!([tab, {"id": "b", "name": "API", "rootCwd": "/shop"}]));
        assert_eq!(called(&old)[0], ("Shop", "Shop"), "an entry from before gives it its name");
        let tab = rename_tab(&old, "a", " Server ", true);
        assert_eq!(called(&tab)[0], ("Shop", "Server"));
        assert_eq!(names(&tab, None), ["Server", "Shop", "API"]);
        assert_eq!(names(&tab, Some("a")), ["API"]);
        let project = rename_project(&tab, "a", "Web shop");
        assert_eq!(called(&project)[0], ("Web shop", "Server"));
        let alike = rename_project(&project, "a", "Server");
        assert!(alike["workspaces"][0].get(PROJECT_NAME).is_none());
        let other = rename_tab(&old, "b", "Tests", false);
        assert_eq!(called(&other), [("Shop", "Shop"), ("Tests", "Tests")]);
    }

    /// A project without a saved tab in its first entry has that entry's name, one name for all
    /// versions.
    #[test]
    fn a_project_alone_has_one_name() {
        let old = config(json!([{"id": "a", "name": "Shop", "rootCwd": "/shop"}]));
        let new = rename_project(&old, "a", "Web shop");
        assert_eq!(new["workspaces"], json!([{"id": "a", "name": "Web shop", "rootCwd": "/shop"}]));
        // Its saved tab deleted, it is that again.
        let tab = json!({"id": "a", "name": "Server", "rootCwd": "/shop", "startCommand": "x",
            "projectName": "Shop"});
        let left = crate::workspaces::clear_layout(&config(json!([tab])), "a");
        assert_eq!(called(&left), [("Shop", "Shop")]);
        assert!(is_bare(&left["workspaces"][0]));
    }

    /// WHEN a saved tab makes a project of its folder THEN the project is called as the folder is,
    /// and the tab as it was typed.
    #[test]
    fn a_saved_tab_s_project_is_called_as_its_folder() {
        let there = config(json!([{"id": "a", "name": "shop", "rootCwd": "/other/shop"}]));
        let name = |folder: &str| {
            let entry = json!({"id": "n", "name": "Frontend", "rootCwd": folder});
            project_name(&named_by_folder(&there, &entry, folder, "/home/me", false)).to_owned()
        };
        assert_eq!(name("/code/shop"), "shop 2");
        assert_eq!(name("/other/shop"), "Frontend", "it leads none");
        assert_eq!(name("/home/me"), "Frontend");
        for (folder, name) in [("C:\\code\\web\\", "web"), ("C:\\", "C:\\"), ("/", "/")] {
            assert_eq!(folder_name(folder), name);
        }
    }
}
