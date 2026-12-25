//! The browser panes' history in the app ([`trunkr_core::web_history`]): one for every pane and
//! window, read from `<data>/browser-history.json` when it is first asked for and written back two
//! seconds after its last change, off the UI thread, and at the quit. Without a data folder it
//! lives as long as the app.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Global, Task};
use serde_json::Value;
use trunkr_config::atomic::write_atomic;
use trunkr_core::browser_pane::Engine;
use trunkr_core::clock::{epoch_ms, epoch_now_ms};
use trunkr_core::web_history::{self, Row, Visit};

/// The engine a search goes to: `settings.browserSearch`, an [`Engine::id`]. Synced.
const ENGINE: &str = "browserSearch";
/// The recent pages of an older version, in the data folder.
const OLDER: &str = "browser-recent.json";
/// How long after its last change the history is written.
const SAVE_AFTER: Duration = Duration::from_secs(2);

struct History {
    pages: Vec<Visit>,
    file: Option<PathBuf>,
    /// Changed since it was written.
    changed: bool,
    /// Writes it once [`SAVE_AFTER`] is over; a further change puts a new one in its place.
    saving: Task<()>,
}

impl Global for History {}

impl History {
    /// What to write now, if anything: where, and what.
    fn unsaved(&mut self) -> Option<(PathBuf, String)> {
        let file = self.file.clone()?;
        std::mem::take(&mut self.changed)
            .then(|| (file, web_history::to_json(&self.pages).to_string()))
    }
}

fn save((file, text): (PathBuf, String)) {
    if let Err(e) = write_atomic(&file, text.as_bytes()) {
        log::error!("browser pane: the history is not saved: {e}");
    }
}

/// The history in `folder`: its file, or the recent pages an older version kept there.
fn read(folder: &std::path::Path) -> Vec<Visit> {
    let json = |file: &PathBuf| {
        std::fs::read(file).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok())
    };
    let now = epoch_now_ms();
    let (file, older) = (folder.join("browser-history.json"), folder.join(OLDER));
    if file.exists() {
        return json(&file).map(|raw| web_history::parse(&raw, now)).unwrap_or_default();
    }
    let at = std::fs::metadata(&older).and_then(|m| m.modified()).map_or(now, epoch_ms);
    json(&older).map(|raw| web_history::parse_recent(&raw, at.min(now))).unwrap_or_default()
}

fn history(cx: &mut App) -> &mut History {
    if !cx.has_global::<History>() {
        let folder = crate::config::data_dir(cx);
        let pages = folder.as_deref().map(read).unwrap_or_default();
        let file = folder.map(|folder| folder.join("browser-history.json"));
        cx.set_global(History { pages, file, changed: false, saving: Task::ready(()) });
        cx.on_app_quit(|cx| {
            if let Some(unsaved) = history(cx).unsaved() {
                save(unsaved);
            }
            std::future::ready(())
        })
        .detach();
    }
    cx.global_mut::<History>()
}

/// Changes the history with `edit`, which says whether it did, and saves it then.
fn change(cx: &mut App, edit: impl FnOnce(&mut Vec<Visit>) -> bool) {
    if !edit(&mut history(cx).pages) {
        return;
    }
    let saving = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_AFTER).await;
        if let Some(unsaved) = cx.update(|cx| history(cx).unsaved()) {
            // Apart from this task: a change while it writes must not end it.
            cx.background_executor().spawn(async move { save(unsaved) }).detach();
        }
    });
    let history = history(cx);
    history.changed = true;
    history.saving = saving;
}

/// The page at `url` loaded without an error.
pub fn record(url: &str, title: &str, cx: &mut App) {
    change(cx, |pages| web_history::record(pages, url, title, epoch_now_ms()));
}

/// The page at `url`, recorded a moment ago, has its title only now.
pub fn retitle(url: &str, title: &str, cx: &mut App) {
    change(cx, |pages| web_history::retitle(pages, url, title));
}

/// Takes the page at `url` out of the history.
pub fn remove(url: &str, cx: &mut App) {
    change(cx, |pages| web_history::remove(pages, url));
}

/// Takes every page out of the history, on the disk at once, and with them what an older version
/// kept there.
pub fn clear(cx: &mut App) {
    let history = history(cx);
    history.pages.clear();
    history.changed = true;
    history.saving = Task::ready(());
    let Some(unsaved) = history.unsaved() else { return };
    let _ = std::fs::remove_file(unsaved.0.with_file_name(OLDER));
    save(unsaved);
}

/// The start page's rows: the dev servers that answer, then the last pages.
pub fn start_rows(servers: &[u16], cx: &mut App) -> Vec<Row> {
    let recent = web_history::recent(&history(cx).pages, 6).into_iter().map(Row::page);
    servers.iter().map(|port| Row::server(*port)).chain(recent).collect()
}

/// The rows for `text` in the address field.
pub fn suggest(text: &str, servers: &[u16], cx: &mut App) -> Vec<Row> {
    let engine = engine(cx);
    web_history::suggest(text, &history(cx).pages, servers, engine, epoch_now_ms())
}

pub fn engine(cx: &App) -> Engine {
    let id = crate::config::setting_value(cx, ENGINE).and_then(Value::as_str);
    id.and_then(Engine::of).unwrap_or_default()
}

pub fn set_engine(engine: Engine, cx: &mut App) {
    crate::config::set_setting(cx, ENGINE, engine.id().into());
}

/// The history of a test, read from `folder` and written there.
#[cfg(test)]
pub(super) fn keep_in(folder: &std::path::Path, cx: &mut App) {
    let file = Some(folder.join("browser-history.json"));
    cx.set_global(History { pages: read(folder), file, changed: false, saving: Task::ready(()) });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first start with a history takes over the recent pages; its own file is read alone.
    #[test]
    fn the_older_recent_pages_are_read_until_there_is_a_history() {
        let folder = tempfile::tempdir().unwrap();
        assert!(read(folder.path()).is_empty());
        let older = folder.path().join(OLDER);
        std::fs::write(&older, r#"[{"url":"http://localhost:5173/","title":"Shop"}]"#).unwrap();
        let pages = read(folder.path());
        assert_eq!((pages.len(), pages[0].count), (1, 1));
        assert_eq!(pages[0].title, "Shop");
        save((folder.path().join("browser-history.json"), web_history::to_json(&[]).to_string()));
        assert!(read(folder.path()).is_empty(), "the older list is read once");
        assert!(older.exists(), "and left where it is");
        // One that does not read is an empty history, not a stop.
        std::fs::write(folder.path().join("browser-history.json"), "{").unwrap();
        assert!(read(folder.path()).is_empty());
    }
}
