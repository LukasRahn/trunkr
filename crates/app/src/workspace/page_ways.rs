//! From a page an agent wrote to the pane its conversation is in: where words about the page go, and
//! where its answer stands. And out of the app, as a file.

use std::path::PathBuf;

use gpui::{App, Context, Window};
use trunkr_chat::pages::Page;
use trunkr_core::layout::PaneId;
use trunkr_pulse::agent_session::Thread;
use trunkr_ui::flash_refused;

use super::Workspace;
use super::all_pages::NO_PAGE;
use crate::page_files_out::{self, Left, Out, SaveAs};
use crate::page_store::{known, store};
use crate::page_tiles;
use crate::pane::PageWay;

impl Workspace {
    /// The pane with the conversation `page` is from, a chat's before a terminal's. `None`: no pane
    /// has it now, or nobody knows it.
    pub(super) fn home_of_page(&self, page: &Page, cx: &App) -> Option<PaneId> {
        let talk = page.conversation.as_deref()?;
        let mut chats = self.chats.iter();
        let chat = chats.find(|(_, chat)| {
            let chat = chat.read(cx);
            chat.agent().id == page.agent && chat.talk_id() == Some(talk)
        });
        let chat = chat.map(|(id, _)| *id).filter(|id| self.chat_in(*id, cx).is_some());
        // Not a pane whose chat went on to another conversation.
        let on = |pane: &PaneId| {
            let chat = self.chat_in(*pane, cx);
            chat.is_none_or(|chat| chat.read(cx).talk_id().is_none_or(|its| its == talk))
        };
        let recorded = || self.pane_in_talk(&Thread::recorded(&page.agent, talk)?).filter(on);
        chat.or_else(recorded)
    }

    /// The file of a page is not where it was, or cannot be opened: `own` is one the app wrote.
    pub(super) fn page_is_missed(
        &mut self,
        pane: PaneId,
        own: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if own {
            store(cx).read(cx).is_missed();
        }
        // A pane says nothing while the list lies over it.
        match self.open.pages.is_some() {
            true => flash_refused(window, cx, NO_PAGE),
            false => self.hint(pane, "It is not there", true, cx),
        }
    }

    /// Saves the page in `file` as the user chose, or copies its picture. `own`: the app wrote it.
    pub(super) fn take_page(
        &mut self,
        pane: PaneId,
        file: PathBuf,
        own: bool,
        way: PageWay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut out = self.page_out(pane, file, own, cx);
        if let Some(view) = self.browser_view_of(pane) {
            out.left = view.read(cx).left_on(&out.file, way == PageWay::Save(SaveAs::Pdf));
        }
        match way {
            PageWay::Save(kind) => page_files_out::save(out, kind, window, cx),
            _ => page_files_out::copy(out, window, cx),
        }
    }

    /// What is taken along of the page in `file`: with the name the user knows it by, and first of
    /// all into the folder it was made in.
    fn page_out(&self, pane: PaneId, file: PathBuf, own: bool, cx: &mut Context<Self>) -> Out {
        let its = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let chat = self.chat_in(pane, cx);
        let talk = chat.as_ref().and_then(|chat| chat.read(cx).talk_id());
        let page = known(cx).filter(|_| own).and_then(|store| store.pages().with_file(its, talk));
        if let Some(page) = page {
            let (at, of) = (page.number_of(its).unwrap_or_default(), page.versions().len());
            let older = if at < of { format!(", version {at}") } else { String::new() };
            let (name, folder) = (format!("{}{older}", page.name()), PathBuf::from(&page.folder));
            let css = Some(page_tiles::css(cx));
            return Out { file, css, name, folder, left: Left::Nothing };
        }
        // One of the user's own files, or a page that is in no list.
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let here = self.panes.get(&pane).map(|pane| pane.git.works_in(&pane.cwd).to_path_buf());
        let folder = match own {
            false => file.parent().map(PathBuf::from),
            true => here,
        };
        let css = own.then(|| page_tiles::css(cx));
        Out { file, css, name, folder: folder.unwrap_or_default(), left: Left::Nothing }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{ClipboardEntry, Entity, ImageFormat, TestAppContext};
    use trunkr_ui::OverlayHost;

    use super::super::all_pages::tests::{page, window};
    use super::super::failover::tests::Cx;
    use super::*;
    use crate::browser_pane::export::{Kind, tests::Fake};
    use crate::page_store::FOLDER;

    fn go(view: &Entity<Workspace>, file: &Path, way: PageWay, cx: &mut Cx) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_page_way(1, file, way, window, cx));
        });
        cx.run_until_parked();
    }

    fn said(cx: &mut Cx) -> Option<String> {
        cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx)?;
            host.read(cx).last_flash().map(|text| text.to_string())
        })
    }

    /// WHEN a page is saved from its menu THEN the user is asked where to, first of all in its
    /// project's folder; what it was asked for is there then, in the look that shows now, and
    /// nothing is said about it. Nothing is written where they thought better of it.
    #[gpui::test]
    fn a_page_is_saved_where_the_user_says(cx: &mut TestAppContext) {
        let (view, cx, two, data) = window(cx);
        let sales = page("Sales", cx).unwrap();
        let file = data.path().join(FOLDER).join(&sales.newest().file);
        let to = tempfile::tempdir().unwrap();
        for (kind, name) in [(SaveAs::Html, "a.html"), (SaveAs::Png, "a.png"), (SaveAs::Pdf, "a")] {
            go(&view, &file, PageWay::Save(kind), cx);
            cx.simulate_new_path_selection(|folder| {
                assert_eq!(folder, two.work.as_path());
                Some(to.path().join(name))
            });
            cx.run_until_parked();
        }
        let read = |name: &str| std::fs::read(to.path().join(name)).unwrap_or_default();
        let html = String::from_utf8(read("a.html")).unwrap();
        let look = cx.update(|_, cx| page_tiles::css(cx));
        assert!(html.contains("Nobody bought a ticket") && html.contains(look.trim_end()));
        assert!(read("a.png").starts_with(b"\x89PNG"));
        assert!(read("a.pdf").starts_with(b"%PDF"), "it gets the ending it was asked for as");
        let asked = cx.update(|_, cx| std::mem::take(&mut cx.global_mut::<Fake>().asked));
        assert_eq!(asked, [(file.clone(), Kind::Picture), (file.clone(), Kind::Pdf)]);
        assert_eq!(said(cx), None);

        go(&view, &file, PageWay::Save(SaveAs::Html), cx);
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!((std::fs::read_dir(to.path()).unwrap().count(), said(cx)), (3, None));
    }

    /// WHEN a page cannot be saved THEN that is said and nothing is left behind; and one that ends
    /// before its page does says that too.
    #[gpui::test]
    fn a_page_that_is_not_saved_says_so(cx: &mut TestAppContext) {
        let (view, cx, _two, data) = window(cx);
        let sales = page("Sales", cx).unwrap();
        let file = data.path().join(FOLDER).join(&sales.newest().file);
        let to = tempfile::tempdir().unwrap();
        let save = |kind: SaveAs, name: &str, cx: &mut Cx| {
            go(&view, &file, PageWay::Save(kind), cx);
            cx.simulate_new_path_selection(|_| Some(to.path().join(name)));
            cx.run_until_parked();
            said(cx).unwrap_or_default()
        };
        cx.update(|_, cx| cx.default_global::<Fake>().cut = true);
        let part = "Saved what fits in a picture, a PDF has all of it";
        assert_eq!(save(SaveAs::Png, "top.png", cx), part);
        cx.update(|_, cx| cx.default_global::<Fake>().fails = true);
        assert_eq!(save(SaveAs::Pdf, "a.pdf", cx), "Could not save the page");
        cx.update(|_, cx| cx.set_global(Fake::default()));
        assert_eq!(save(SaveAs::Html, "no/such/a.html", cx), "Could not save the page");
        assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 1);
        // Its file went meanwhile: nobody is asked where to.
        std::fs::remove_file(&file).unwrap();
        go(&view, &file, PageWay::Save(SaveAs::Png), cx);
        assert!(!cx.did_prompt_for_new_path());
    }

    /// WHEN a page is copied as a picture THEN that is on the clipboard and said, as every copy is.
    #[gpui::test]
    fn a_page_is_copied_as_a_picture(cx: &mut TestAppContext) {
        let (view, cx, _two, data) = window(cx);
        let sales = page("Sales", cx).unwrap();
        let file = data.path().join(FOLDER).join(&sales.newest().file);
        go(&view, &file, PageWay::Copy, cx);
        let copied = cx.read_from_clipboard().expect("nothing is copied");
        let [ClipboardEntry::Image(image)] = copied.entries() else { panic!("{copied:?}") };
        assert!(image.format() == ImageFormat::Png && image.bytes().starts_with(b"\x89PNG"));
        assert_eq!(said(cx).as_deref(), Some("Copied"));

        cx.update(|_, cx| cx.default_global::<Fake>().fails = true);
        go(&view, &file, PageWay::Copy, cx);
        assert_eq!(said(cx).as_deref(), Some("Could not copy the page"));
    }

    /// WHEN a page is saved THEN its file is called what the user knows it by, an older version
    /// with its number; a file of the user's own keeps its name, its folder and its look.
    #[gpui::test]
    fn a_page_is_saved_under_its_name(cx: &mut TestAppContext) {
        let (view, cx, two, data) = window(cx);
        let checkout = page("Checkout", cx).unwrap();
        cx.update(|_, cx| {
            store(cx).update(cx, |store, cx| store.rename(&checkout.id, "Pay here", cx));
        });
        let out = |file: PathBuf, own: bool, cx: &mut Cx| {
            let out = view.update(cx, |ws, cx| ws.page_out(1, file, own, cx));
            (out.name, out.folder, out.css.is_some())
        };
        let pages = data.path().join(FOLDER);
        let [first, second] = checkout.versions() else { panic!("two versions") };
        let named = |name: &str| (name.to_owned(), two.work.clone(), true);
        assert_eq!(out(pages.join(&second.file), true, cx), named("Pay here"));
        assert_eq!(out(pages.join(&first.file), true, cx), named("Pay here, version 1"));
        let mine = two.work.join("notes").join("plan.v2.html");
        let folder = two.work.join("notes");
        assert_eq!(out(mine, false, cx), ("plan.v2".to_owned(), folder, false));
    }
}
