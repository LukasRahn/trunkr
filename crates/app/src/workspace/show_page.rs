//! `show_page`: an agent in a terminal shows a page it wrote, as one in a chat puts it into its
//! answer. The page is stored as every other one is, whatever it came in, so it loads nothing, has
//! its versions and stands in the list of all pages. The first time a card asks whether it opens
//! beside the agent's pane; its next versions come into the open page by themselves. One the user
//! closed or did not want stays closed, and none ever opens again without a click of theirs.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use gpui::{App, AppContext as _, Context, Window};
use trunkr_chat::page;
use trunkr_chat::pages::{Page, Writer, Written};
use trunkr_core::agent_tools::{MAX_PAGE_FILE, Outcome, PageAsk, PageFrom};
use trunkr_core::layout::PaneId;
use trunkr_core::page_files::{HtmlFile, html_file, there_without_links};
use trunkr_core::sftp::visible_name;

use super::Workspace;
use super::page_home::Seat;
use crate::agent_tools::Reply;
use crate::browser_pane::own_file;
use crate::page_store::{self, store};
use crate::page_tiles;

const OFF: &str = "The user has switched pages off in Trunkr's Settings: say it in words.";
const IN_CHAT: &str = "Your answers show in a chat that draws pages: write this one into your \
    answer, as a fenced block whose first line is ```html page and its title.";
/// The list has no page of these words: they were not written, or the user took them out of it.
const NOT_STORED: &str = "The page could not be stored, or the user removed this very page from \
    their list.";
/// What the agent hears of a page the user does not look at any more.
const STAYS_SHUT: &str = "It is stored. The user closed this page or did not want it beside their \
    terminal, so it stays closed. It is in Trunkr's list of pages, which its search finds as \
    \"Pages\u{2026}\". When they ask to see it again, call show_page with `again`.";
pub(super) const DECLINED: &str = "The user does not want it beside their terminal now. It is in \
    Trunkr's list of pages all the same, which its search finds as \"Pages\u{2026}\". Do not ask \
    again unless they do.";

/// The page a card asks about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NewPage {
    /// Which one, and what the user knows it by.
    pub id: String,
    pub name: String,
    /// The user saw it before, or did not want to: no setting opens it again.
    pub anyway: bool,
}

/// What became of the agents' pages in this run, by their id.
#[derive(Default)]
pub(super) struct Answered {
    /// Those the user saw or did not want: what of them is not open was closed.
    seen: HashSet<String>,
    /// Those another page of the same agent took the place of: nobody closed them.
    gave_way: HashSet<String>,
}

/// The words of the page in the agent's file at `path`, which is in one of the folders `roots`.
/// Reads the disk.
fn words_of(path: &Path, roots: &[PathBuf]) -> Result<String, String> {
    let at = path.display();
    if !there_without_links(path) {
        return Err(format!("No file at {at}, or a link leads there. Send the page as `html`."));
    }
    let real = std::fs::canonicalize(path).map_err(|_| format!("No file at {at}"))?;
    let within = |root: &PathBuf| {
        let whole = root.is_absolute() && root.parent().is_some();
        whole && std::fs::canonicalize(root).is_ok_and(|root| real.starts_with(root))
    };
    if !real.is_file() || html_file(&real, &[]).is_err() {
        return Err(format!("No .html file at {at}"));
    }
    if !roots.iter().any(within) {
        let folder = roots.first().map(|root| root.display().to_string()).unwrap_or_default();
        return Err(format!(
            "Not in this tab's folder ({folder}): write it there, or send `html`."
        ));
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&real).map_err(|e| format!("{at} does not read: {e}"))?;
    file.take(MAX_PAGE_FILE + 1).read_to_end(&mut bytes).map_err(|e| format!("{at}: {e}"))?;
    if bytes.len() as u64 > MAX_PAGE_FILE {
        return Err(format!("The page is larger than {} KB.", MAX_PAGE_FILE / 1024));
    }
    let text = String::from_utf8(bytes).ok().filter(|text| !text.contains('\0'));
    let text = text.ok_or_else(|| format!("{at} is no UTF-8 text."))?;
    let text = text.trim_start_matches('\u{feff}');
    // One the user saved from here comes back with the head it got.
    let html = page::parts_of(text).map_or(text, |(_, html)| html);
    match html.trim().is_empty() {
        true => Err(format!("{at} is empty.")),
        false => Ok(html.to_owned()),
    }
}

impl Workspace {
    /// `show_page`: stores the page, then shows it where it is open, asks whether to open it, or
    /// says that it stays closed.
    pub(super) fn ask_show_page(
        &mut self,
        pane: PaneId,
        ask: PageAsk,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        if !page_store::are_on(cx) {
            return self.refuse(pane, &reply, OFF);
        }
        if self.chat_in(pane, cx).is_some() {
            return self.refuse(pane, &reply, IN_CHAT);
        }
        let PageAsk { title, from, again } = ask;
        let writer = self.page_writer(pane, cx);
        let mut roots = vec![PathBuf::from(&writer.folder)];
        roots.extend(self.tool_files_root(pane, cx).map(|(_, root)| root));
        let (store, css) = (store(cx), page_tiles::css(cx));
        cx.spawn(async move |this, cx| {
            let html = match from {
                PageFrom::Html(html) => Ok(html),
                PageFrom::File(path) => {
                    cx.background_spawn(async move { words_of(&path, &roots) }).await
                }
            };
            let html = match html {
                Ok(html) => html,
                Err(why) => {
                    let _ = this.update(cx, |ws, _| ws.refuse(pane, &reply, why));
                    return;
                }
            };
            let page = Written { block: 0, title, nth: 0, html, at: None };
            let (file, talk) = (page.file(), writer.conversation.clone());
            let stored = store.read_with(cx, |store, _| store.note_one(writer, page, css.into()));
            // It comes to its end with or without a word.
            let _ = stored.recv().await;
            let _ = this.update(cx, |ws, cx| {
                let list = store.read(cx).pages();
                match list.with_file(&file, talk.as_deref()).cloned() {
                    Some(page) => ws.page_is_stored(pane, page, &file, again, reply, cx),
                    None => ws.refuse(pane, &reply, NOT_STORED),
                }
            });
        })
        .detach();
    }

    /// Who writes a page in pane `pane`.
    fn page_writer(&self, pane: PaneId, cx: &App) -> Writer {
        let known = self.panes.get(&pane).and_then(|p| p.agent.remembered.as_ref());
        let agent = known.map(|thread| thread.agent.name());
        let agent = agent.or_else(|| self.agent_of(pane, cx).map(|def| def.id));
        let talk = known.map(|thread| thread.id.clone());
        Writer {
            agent: agent.unwrap_or_default().to_owned(),
            conversation: talk.or_else(|| self.pulse_of(pane, cx)?.sid),
            folder: self.works_in(pane, cx).to_string_lossy().into_owned(),
        }
    }

    /// The version of `page` in `file` is there: what becomes of it.
    fn page_is_stored(
        &mut self,
        pane: PaneId,
        page: Page,
        file: &str,
        again: bool,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        if !self.panes.contains_key(&pane) {
            return self.refuse(pane, &reply, trunkr_core::agent_tools::UNKNOWN_PANE);
        }
        let number = page.number_of(file).unwrap_or_default();
        let says = |what: String| {
            self.launcher.tool_answered(pane);
            let _ = reply.try_send(Outcome::ok(what));
        };
        // The panes that had the newest version go on to this one by themselves.
        if self.pane_with_page(&page, cx).is_some() {
            let count = page.newest().count;
            let which = if count > 1 { format!("version {count} ") } else { String::new() };
            return says(format!("The user has the page open: {which}is there now."));
        }
        let known = self.answered_pages.seen.contains(&page.id);
        if known && !again {
            return says(STAYS_SHUT.to_owned());
        }
        // Of a page with an earlier version nobody knows any more whether it was closed.
        let earlier = number > 1 && !self.answered_pages.gave_way.contains(&page.id);
        let anyway = known || again || earlier;
        let card = NewPage { name: visible_name(page.name()), id: page.id, anyway };
        self.ask_to_open_page(pane, card, reply, cx);
    }

    /// The browser pane that has `page` open, in any version, the tab in front before the others.
    /// Also one that was not on screen since the start.
    pub(super) fn pane_with_page(&self, page: &Page, cx: &mut App) -> Option<PaneId> {
        let mut tabs: Vec<usize> = (0..self.tabs.count()).collect();
        tabs.sort_by_key(|index| *index != self.tabs.active_index());
        let panes = tabs.into_iter().flat_map(|index| self.panes_in_tab(index));
        panes.into_iter().filter(|pane| self.is_browser(*pane)).find(|pane| {
            let file = own_file(&self.page_address(*pane, cx), cx);
            file.is_some_and(|file| page.number_of(&file).is_some())
        })
    }

    /// The user did not want page `id` beside the terminal, or it opens now.
    pub(super) fn page_is_answered(&mut self, id: &str) {
        self.answered_pages.gave_way.remove(id);
        self.answered_pages.seen.insert(id.to_owned());
    }

    /// The card's yes: the newest version of the page beside pane `pane`, or in a tab of its own where
    /// that has no room there. Its agent's next page takes the place of the one before, unless the user
    /// left something on that; the place of a page the user opened there only on their click.
    pub(super) fn show_new_page(
        &mut self,
        pane: PaneId,
        page: &NewPage,
        clicked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let list = store(cx).read(cx);
        let newest = list.pages().page(&page.id).map(|page| page.newest().file.clone());
        let path = newest.and_then(|file| list.path_of(&file)).filter(|path| path.is_file());
        let url = path.and_then(|p| html_file(&p, &[]).ok().as_ref().map(HtmlFile::url));
        let url = url.ok_or("Not shown: the page is not there any more")?;
        let of_agent: Vec<PaneId> = self.pages_opened_by(pane).collect();
        let beside = match self.seat_of_page(pane, |id| clicked || of_agent.contains(&id), cx) {
            Seat::In(there, view) => {
                let had = view.read(cx).own_page().and_then(|(_, page)| Some(page?.id.clone()));
                if let Some(had) = had.filter(|had| self.answered_pages.seen.remove(had)) {
                    self.answered_pages.gave_way.insert(had);
                }
                self.unmaximize_tab_of(pane);
                view.update(cx, |view, cx| view.come_to(&url, window, cx));
                Some(there)
            }
            Seat::Beside(by) => {
                let new = self.split_page(by, &url, cx);
                new.inspect(|new| _ = self.browsers.by_agent.insert(*new, (pane, clicked)))
            }
            Seat::Alone => None,
        };
        let at = if beside.is_some() { "in a pane beside yours" } else { "in a tab of its own" };
        if beside.is_none() {
            self.in_main(window, cx, move |ws, window, cx| {
                let new = ws.page_alone(pane, &url, !clicked, window, cx);
                ws.browsers.by_agent.insert(new, (pane, false));
            });
        }
        self.page_is_answered(&page.id);
        Ok(format!("the page is open {at} and follows each new version."))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::agent_tools::{ALLOWED, SHOW_PAGE};

    use super::super::agent_asks::tests::{allowable, asked, card_of, click_of, setup_with};
    use super::super::pulse::tests::draw;
    use super::*;
    use crate::agent_tools::ToolRequest;
    use crate::config::{AppConfig, load_isolated, set_setting};
    use crate::page_store::FOLDER;

    type Cx = VisualTestContext;

    const CARD_UP: &str = "(a card is up)";

    /// A folder with no link on the way to it, which macOS has to its own.
    fn folder() -> tempfile::TempDir {
        let temp = std::env::temp_dir();
        let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
        tempfile::tempdir_in(temp).unwrap()
    }

    /// Pane 1 in the project on `root`, and a config that is kept in `data`.
    fn window<'a>(
        cx: &'a mut TestAppContext,
        data: &Path,
        root: &Path,
    ) -> (Entity<Workspace>, &'a mut Cx) {
        #[cfg(page)]
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let (view, cx) = setup_with(cx, data, 1, Some(root));
        cx.update(|_, cx| {
            // Its shell never ran, and would be in the home folder.
            view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().cwd = root.to_path_buf());
            let mut file = load_isolated(data);
            file.config = cx.global::<AppConfig>().0.config.clone();
            cx.set_global(AppConfig(file));
        });
        (view, cx)
    }

    /// What the agent in pane 1 hears at once of a page it shows, else that a card is up.
    fn shows(
        view: &Entity<Workspace>,
        title: &str,
        from: PageFrom,
        again: bool,
        cx: &mut Cx,
    ) -> String {
        let ask = PageAsk { title: title.into(), from, again };
        let heard = asked(view, |reply| ToolRequest::ShowPage { pane: 1, ask, reply }, cx);
        heard.try_recv().map_or_else(|_| CARD_UP.into(), |out| out.text)
    }

    fn html(text: &str) -> PageFrom {
        PageFrom::Html(format!("<h1>{text}</h1>"))
    }

    fn click(label: &str, cx: &mut Cx) {
        click_of(1, label, cx);
        draw(cx);
    }

    /// The browser panes, each with the file of the page it shows.
    fn open(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<(PaneId, String)> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let panes = trunkr_core::layout::panes(ws.tabs.active()).into_iter();
            let url = |id| Some(ws.browser_view_of(id)?.read(cx).url().to_owned());
            let urls: Vec<_> = panes.map(|id| (id, url(id).unwrap_or_default())).collect();
            let file = |(id, url): (PaneId, String)| (id, own_file(&url, cx).unwrap_or_default());
            urls.into_iter().map(file).collect::<Vec<_>>()
        })
        .into_iter()
        .filter(|(id, _)| *id != 1)
        .collect()
    }

    fn page(title: &str, cx: &mut Cx) -> Option<Page> {
        cx.update(|_, cx| {
            let all = store(cx).read(cx).pages().all();
            all.into_iter().find(|page| page.title() == title).cloned()
        })
    }

    fn versions(title: &str, cx: &mut Cx) -> usize {
        page(title, cx).map_or(0, |page| page.versions().len())
    }

    fn close(view: &Entity<Workspace>, pane: PaneId, cx: &mut Cx) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        cx.run_until_parked();
        draw(cx);
    }

    /// WHEN an agent in a terminal shows a page THEN a card asks about it by its title once, and it
    /// opens beside that pane as a page like every other one; its next version needs no card. Once
    /// the user closed it, it stays closed, and only a card opens it again.
    #[cfg(page)]
    #[gpui::test]
    fn a_page_opens_beside_once_the_user_agrees(cx: &mut TestAppContext) {
        let (data, root) = (folder(), folder());
        let (view, cx) = window(cx, data.path(), root.path());
        assert_eq!(shows(&view, "Sales", html("One"), false, cx), CARD_UP);
        let (title, _, yes) = card_of(&view, 1, cx).unwrap();
        assert_eq!((title.as_str(), yes), ("Show \u{201c}Sales\u{201d} beside?", "Show"));
        assert_eq!(allowable(&view, 1, cx), Some(SHOW_PAGE));
        assert!(open(&view, cx).is_empty());
        click("Show", cx);
        let sales = page("Sales", cx).unwrap();
        assert_eq!(sales.folder, root.path().to_string_lossy());
        let [(beside, file)] = &open(&view, cx)[..] else { panic!("no page beside") };
        assert_eq!(file, &sales.newest().file);
        assert_eq!(cx.update(|_, cx| view.read(cx).active), 1, "the keys stay where they were");

        let said = shows(&view, "Sales", html("Two"), false, cx);
        assert_eq!(said, "The user has the page open: version 2 is there now.");
        assert_eq!((card_of(&view, 1, cx), versions("Sales", cx)), (None, 2));
        let files = page("Sales", cx).unwrap().versions().to_vec();
        assert_eq!(open(&view, cx), [(*beside, files[1].file.clone())], "it comes by itself");

        close(&view, *beside, cx);
        assert_eq!(shows(&view, "Sales", html("Three"), false, cx), STAYS_SHUT);
        assert_eq!((open(&view, cx).len(), versions("Sales", cx)), (0, 3));
        cx.update(|_, cx| set_setting(cx, ALLOWED, json!({SHOW_PAGE: true})));
        assert_eq!(shows(&view, "Sales", html("Three"), false, cx), STAYS_SHUT);
        assert_eq!(shows(&view, "Sales", html("Three"), true, cx), CARD_UP, "whatever is allowed");
        assert_eq!(allowable(&view, 1, cx), None);
        click("Show", cx);
        let newest = page("Sales", cx).unwrap().newest().file.clone();
        assert_eq!(open(&view, cx).into_iter().map(|(_, file)| file).collect::<Vec<_>>(), [newest]);
    }

    /// WHEN the user does not want a page beside their terminal THEN it is in the list of pages and
    /// no other version of it asks. On their Allow a page comes without a card, and the next one of
    /// that agent takes its place.
    #[cfg(page)]
    #[gpui::test]
    fn a_page_nobody_wants_stays_in_the_list(cx: &mut TestAppContext) {
        let (data, root) = (folder(), folder());
        let (view, cx) = window(cx, data.path(), root.path());
        assert_eq!(shows(&view, "Sales", html("One"), false, cx), CARD_UP);
        click("No", cx);
        assert_eq!((open(&view, cx).len(), versions("Sales", cx)), (0, 1));
        assert_eq!(shows(&view, "Sales", html("Two"), false, cx), STAYS_SHUT);
        assert_eq!((card_of(&view, 1, cx), versions("Sales", cx)), (None, 2));

        cx.update(|_, cx| set_setting(cx, ALLOWED, json!({SHOW_PAGE: true})));
        let said = shows(&view, "Hall", html("One"), false, cx);
        assert!(said.starts_with("Allowed by the user's setting: the page is open"), "{said}");
        draw(cx);
        let first = open(&view, cx);
        let said = shows(&view, "Ways in", html("One"), false, cx);
        assert!(said.starts_with("Allowed by the user's setting"), "{said}");
        draw(cx);
        let second = open(&view, cx);
        assert_eq!((first.len(), second.len()), (1, 1));
        assert_eq!(first[0].0, second[0].0, "in the same pane");
        assert_eq!(second[0].1, page("Ways in", cx).unwrap().newest().file);
        // It made room for the other one: the user never closed it.
        let said = shows(&view, "Hall", html("Two"), false, cx);
        assert!(said.starts_with("Allowed by the user's setting"), "{said}");
    }

    /// WHEN the user wrote or chose something on a page THEN another one its agent may show without a
    /// card does not take its place, nor the user from where they are.
    #[cfg(page)]
    #[gpui::test]
    fn a_page_in_use_keeps_its_pane(cx: &mut TestAppContext) {
        let (data, root) = (folder(), folder());
        let (view, cx) = window(cx, data.path(), root.path());
        cx.update(|_, cx| set_setting(cx, ALLOWED, json!({SHOW_PAGE: true})));
        shows(&view, "Hall", html("One"), false, cx);
        draw(cx);
        let hall = open(&view, cx);
        let pane = cx.update(|_, cx| view.read(cx).browser_view_of(hall[0].0)).unwrap();
        cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.page_hears(r#"{"used":true}"#, window, cx));
        });
        let said = shows(&view, "Ways in", html("One"), false, cx);
        assert!(said.contains("the page is open in a tab of its own"), "{said}");
        draw(cx);
        assert_eq!(open(&view, cx), hall, "the tab the user is in");
        let all = cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.tabs.count(), ws.tabs.active_index(), ws.active)
        });
        assert_eq!(all, (2, 0, 1));
        let said = shows(&view, "Ways in", html("Two"), false, cx);
        assert_eq!(said, "The user has the page open: version 2 is there now.");
    }

    /// WHEN pages are off, or the agent's answers can show them THEN nothing is stored nor asked,
    /// and the agent hears what to do instead.
    #[gpui::test]
    fn a_page_nobody_can_show_says_so(cx: &mut TestAppContext) {
        let (data, root) = (folder(), folder());
        let (view, cx) = window(cx, data.path(), root.path());
        cx.update(|_, cx| set_setting(cx, "chatPages", json!(false)));
        assert_eq!(shows(&view, "Sales", html("One"), false, cx), OFF);
        assert_eq!((card_of(&view, 1, cx), versions("Sales", cx)), (None, 0));
    }

    /// WHEN an agent names a file as its page THEN that is taken as it is now: only an HTML file of
    /// its tab's folder with no link on the way, not too large, and text.
    #[gpui::test]
    fn a_page_comes_from_a_file_of_the_tab(cx: &mut TestAppContext) {
        let (data, root, other) = (folder(), folder(), folder());
        let (view, cx) = window(cx, data.path(), root.path());
        let put = |name: &str, bytes: &[u8]| {
            std::fs::write(root.path().join(name), bytes).unwrap();
            PageFrom::File(root.path().join(name))
        };
        let good = put("sales.html", b"\xef\xbb\xbf<h1>From a file</h1>");
        assert_eq!(shows(&view, "Sales", good, false, cx), CARD_UP);
        click("No", cx);
        let file = page("Sales", cx).unwrap().newest().file.clone();
        let stored = std::fs::read_to_string(data.path().join(FOLDER).join(file)).unwrap();
        assert!(stored.contains("<h1>From a file</h1>") && !stored.contains('\u{feff}'));

        std::fs::write(other.path().join("a.html"), "<p>").unwrap();
        for (from, why) in [
            (PageFrom::File(root.path().join("none.html")), "No file at"),
            (PageFrom::File(other.path().join("a.html")), "Not in this tab's folder"),
            (put("empty.html", b" \n"), "is empty"),
            (put("odd.html", b"\xff\xfe<\0p\0"), "is no UTF-8 text"),
            (put("large.html", &vec![b'a'; MAX_PAGE_FILE as usize + 1]), "larger than 256 KB"),
        ] {
            let said = shows(&view, "Other", from.clone(), false, cx);
            assert!(said.contains(why), "{from:?}: {said}");
        }
        assert_eq!((card_of(&view, 1, cx), versions("Other", cx)), (None, 0));
    }

    /// WHEN a file is reached through a link THEN its words are not taken, wherever it leads.
    #[cfg(unix)]
    #[test]
    fn a_link_is_no_page() {
        let root = folder();
        let real = root.path().join("a.html");
        std::fs::write(&real, "<p>One").unwrap();
        assert!(words_of(&real, &[root.path().to_path_buf()]).is_ok());
        let link = root.path().join("b.html");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let said = words_of(&link, &[root.path().to_path_buf()]).unwrap_err();
        assert!(said.contains("a link leads there"), "{said}");
    }
}
