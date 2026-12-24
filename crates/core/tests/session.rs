//! The session through the real config file: what the autosave writes, a restart reads back.

use serde_json::json;
use trunkr_config::repair::Platform;
use trunkr_config::store::{ConfigFile, Fallback};
use trunkr_core::projects::Place;
use trunkr_core::session::{self, Restored, Tab};

#[test]
fn a_saved_session_comes_back_after_a_restart_and_stays_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let tabs = vec![
        Tab {
            title: "Tab 1".into(),
            tree: json!({"type": "leaf", "id": "pane-1", "cwd": "/home/u", "name": "Adalbert"}),
            workspace_id: None,
            open_root: None,
            place: Some(Place::here("/home/u/proj", "/home/u/proj.worktrees/fix")),
        },
        Tab {
            title: "proj".into(),
            tree: json!({"type": "split", "id": "split-2", "direction": "row", "children": [
                {"type": "leaf", "id": "pane-3", "cwd": "/home/u/proj", "color": "#ff8800"},
                {"type": "leaf", "id": "pane-4", "cwd": "/home/u/proj/src", "browser": {"x": 1}}
            ], "sizes": [0.25, 0.75]}),
            workspace_id: Some("w1".into()),
            open_root: Some("/home/u/proj".into()),
            place: None,
        },
    ];

    let file = ConfigFile::open(&path, Platform::current());
    let mut config = file.config.clone();
    let workspaces = json!([{"id": "w1", "name": "proj", "rootCwd": "/home/u/proj"}]);
    config.insert("workspaces".into(), workspaces);
    assert!(session::save(&mut config, session::snapshot(&tabs, 1)));
    assert!(file.save(&config).unwrap());

    let reopened = ConfigFile::open(&path, Platform::current());
    assert_eq!(reopened.fallback, Fallback::None);
    let back = session::restore(&reopened.config).unwrap();
    assert_eq!(back, Restored { tabs, active: 1, sessions: Default::default() });

    // The next autosave finds nothing to write: a session survives any number of restarts.
    let again = session::snapshot(&back.tabs, back.active);
    assert_eq!(again.to_string(), reopened.config["lastLayout"].to_string());
    let mut config = reopened.config.clone();
    assert!(!session::save(&mut config, again));
}
