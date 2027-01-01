//! Whose data a page has, and how it goes: a project's pages may keep theirs apart from everybody
//! else's (`settings.browserOwnData`), and "Clear browsing data…" empties the store a page is in.
//!
//! A store is emptied while no page is in it: one that runs on would put back what it still knows.
//! So the workspace, which knows every pane, closes them all for it ([`BrowserPane::clear_store`]).

use gpui::Task;
use trunkr_core::browser_pane::{OWN_DATA_KEY, has_own_data, with_own_data};

use super::*;

/// How long a page that was closed may still write what its script had at hand.
#[cfg(page)]
const LAST_WRITES: Duration = Duration::from_millis(300);
/// How long an engine may take to empty a store, a large cache too.
#[cfg(page)]
const LONGEST: Duration = Duration::from_secs(60);

/// Whether this system keeps the stores of projects apart.
fn keeps_apart() -> bool {
    #[cfg(page)]
    return page::keeps_apart();
    #[cfg(not(page))]
    false
}

/// The project of a pane's tab.
#[derive(Clone, PartialEq, Eq)]
pub struct Project {
    folder: String,
    /// Its pages keep their data apart.
    own: bool,
}

impl Project {
    pub fn of(folder: String, cx: &App) -> Project {
        let own = crate::config::setting_value(cx, OWN_DATA_KEY);
        let own = keeps_apart() && has_own_data(own, &folder, cfg!(windows));
        Project { folder, own }
    }
}

/// What the app itself remembers of the pages in `store` goes: the permissions the user gave them,
/// and the history, which every store shares.
pub fn forget(store: &Store, cx: &mut App) {
    history::clear(cx);
    asks::forget_permissions(store, cx);
}

/// Deletes the folder of a store no page is in any more. One that is gone already is fine.
#[cfg(page)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(super) fn delete_store(folder: &std::path::Path) {
    if let Err(e) = std::fs::remove_dir_all(folder)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("browser pane: an old store stays: {e}");
    }
}

impl BrowserPane {
    /// The store a page of `url` in this pane is in.
    pub(super) fn store_for(&self, url: &str) -> Store {
        if let Some(on) = self.server_of(url) {
            // Where the system keeps one store for all, nothing of it is kept.
            return if keeps_apart() { Store::server(&on.ssh) } else { Store::Private(self.slot) };
        }
        let own = self.project.as_ref().filter(|project| project.own);
        Store::of(url, self.slot, own.map(|project| project.folder.as_str()))
    }

    /// The store its page is in, while it has one.
    pub(super) fn store(&self) -> Option<&Store> {
        #[cfg(all(test, page))]
        if self.fake.is_some() {
            return self.fake_store.as_ref();
        }
        #[cfg(page)]
        return self.page.as_ref().map(|page| page.store());
        #[cfg(not(page))]
        None
    }

    /// Whether its page is in `store`.
    pub fn is_in(&self, store: &Store) -> bool {
        self.store() == Some(store)
    }

    /// Whether the page it is to load goes into `store`.
    pub fn goes_into(&self, store: &Store) -> bool {
        self.store_for(self.url()) == *store
    }

    /// The project of its tab, as of this frame. A page whose data is another store's now is
    /// closed: a new one loads its address there.
    pub fn set_project(
        &mut self,
        project: Option<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project == project {
            return;
        }
        self.project = project;
        let held = self.store().filter(|held| held.is_kept());
        if held.is_some_and(|held| *held != self.store_for(self.url())) {
            self.sleep(window, cx);
        }
    }

    /// Closes the page and empties its store: whether that worked. Every other page of the store
    /// is closed already.
    pub fn clear_store(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        #[cfg(page)]
        let page = self.page.clone();
        self.sleep(window, cx);
        #[cfg(page)]
        if let Some(page) = page {
            use gpui::FutureExt as _;
            let store = page::Emptier::of(page);
            return cx.spawn(async move |_, cx| {
                cx.background_executor().timer(LAST_WRITES).await;
                let (told, heard) = async_channel::bounded(1);
                store.empty(told);
                let empty = heard.recv().with_timeout(LONGEST, cx.background_executor()).await;
                matches!(empty, Ok(Ok(true)))
            });
        }
        // A test's page has no engine.
        Task::ready(cfg!(test))
    }

    /// The rows of More for the store the page is in.
    pub(super) fn data_items(&self, act: bar::MakeRow) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let project = self.project.clone().filter(|_| keeps_apart() && self.server().is_none());
        if let Some(Project { folder, own }) = project {
            let switch = MenuItem::item("Own data for this project", move |_, cx| {
                let kept = crate::config::setting_value(cx, OWN_DATA_KEY);
                let kept = with_own_data(kept, &folder, !own, cfg!(windows));
                crate::config::set_setting(cx, OWN_DATA_KEY, kept);
                cx.refresh_windows();
            });
            let tip = "The pages of this project keep cookies and logins of their own, on this \
                       device.";
            items.push(switch.icon(icons::FOLDER).current(own).tip(tip));
        }
        if self.store().is_some_and(Store::is_kept) {
            let clear = act("Clear browsing data\u{2026}", None, |p, window, cx| {
                p.ask_clear(window, cx);
            });
            items.push(clear.icon(icons::TRASH).danger());
        }
        items
    }

    /// Asks before everything goes that the pages in this one's store left there.
    fn ask_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store().cloned() else { return };
        let where_to = match store {
            Store::Project(_) => "in this project",
            Store::Server(_) => "on this server",
            _ => "here",
        };
        let passwords = if cfg!(windows) { " Saved passwords stay." } else { "" };
        let body =
            format!("Signs you out of every site {where_to}. The history goes too.{passwords}");
        let this = cx.entity().downgrade();
        let asked = move |yes: bool, _: &mut Window, cx: &mut App| {
            if yes {
                let _ = this.update(cx, |_, cx| cx.emit(BrowserEvent::Clear(store.clone())));
            }
        };
        trunkr_ui::confirm(window, cx, "Clear browsing data?", body, "Clear", "Cancel", asked);
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_core::page_asks::AskId;

    use super::super::tests::{camera, more_in, narrow_pane};
    use super::*;

    const SITE: &str = "https://example.com/";

    /// The pane has a page of [`SITE`] in `store`.
    fn page_in(p: &mut BrowserPane, store: &Store) {
        let (url, title) = (SITE.to_owned(), String::new());
        let committed = url.clone();
        p.fake = Some(PageState { url, committed, title, can_back: false, can_forward: false });
        p.fake_store = Some(store.clone());
    }

    /// More offers a project's own data only in a project, and to clear what is kept: not of a
    /// file's page, which keeps nothing.
    #[gpui::test]
    fn more_has_the_rows_that_fit_the_store(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let rows = |store: Store, project: bool, cx: &mut VisualTestContext| {
            pane.update(cx, |p, _| {
                page_in(p, &store);
                p.project = project.then(|| Project { folder: "/shop".into(), own: false });
            });
            let more = more_in(&pane, 900.0, cx);
            let at = more.iter().position(|row| row == "Search with").unwrap();
            more[at + 1..].to_vec()
        };
        let (own, clear) = ("Own data for this project", "Clear browsing data\u{2026}");
        assert_eq!(rows(Store::Shared, false, cx), [clear]);
        let apart = keeps_apart().then_some(own);
        let both: Vec<_> = apart.into_iter().chain([clear]).collect();
        assert_eq!(rows(Store::Shared, true, cx), both);
        assert_eq!(rows(Store::Private(1), false, cx), [""; 0]);
    }

    /// What the user allowed a site goes with the data of its store alone, and the history goes
    /// from the disk at once.
    #[gpui::test]
    fn clearing_forgets_the_stores_permissions_and_the_history(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("browser-history.json");
        let older = folder.path().join("browser-recent.json");
        std::fs::write(&older, r#"[{"url":"http://localhost:5173/","title":"Shop"}]"#).unwrap();
        let (host, cx) = narrow_pane(Device::Fit, cx);
        cx.update(|_, cx| history::keep_in(folder.path(), cx));
        let pane = host.update(cx, |h, _| h.pane.clone());
        let project = Store::Project("/shop".into());
        // Whether the site has to ask in `store`, where it hears a no.
        let asks = |store: &Store, cx: &mut VisualTestContext| {
            pane.update_in(cx, |p, window, cx| {
                page_in(p, store);
                p.answered.clear();
                p.on_ask(AskId(1), camera(SITE), true, window, cx);
                let asks = p.answered.is_empty();
                p.decide(false, window, cx);
                asks
            })
        };
        assert!(asks(&Store::Shared, cx) && asks(&project, cx));
        assert!(!asks(&Store::Shared, cx) && !asks(&project, cx), "each is asked once");
        cx.update(|_, cx| {
            history::record("https://example.com/a", "A", cx);
            assert_eq!(history::start_rows(&[], cx).len(), 2);
            forget(&project, cx);
            assert_eq!(history::start_rows(&[], cx).len(), 0);
        });
        assert!(!older.exists(), "what an older version kept goes too");
        assert!(!std::fs::read_to_string(&file).unwrap().contains("example.com"));
        assert!(asks(&project, cx), "the store that was cleared asks again");
        assert!(!asks(&Store::Shared, cx), "and no other one");
    }
}
