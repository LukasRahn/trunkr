//! An element picked on a web page ([`crate::browser_pane`]) on its way into the prompt of an agent
//! of the same checkout: which agents there are for it, and its text and its picture there. Both
//! are pastes by the user's click, and neither ends in an Enter: the words are a page's.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Image, ImageFormat, Window};
use trunkr_core::drop_path_quote::{PasteTarget, PathPasteRefusal};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::pasted_images::{ImagePasteRefusal, save_pasted_image};
use trunkr_core::sftp::visible_name;

use super::Workspace;
use super::send::Put;
use crate::browser_pane::PickAgent;
use crate::pane::file_paste::image_destination;

const NO_PICTURE: &str = "Picture not copied";
/// Between the text and the picture's path: agents take a path for a picture only as a paste of
/// its own, and two that follow at once can be one to them.
const NEXT_PASTE: Duration = Duration::from_millis(400);

impl Workspace {
    /// The agents that work where browser pane `browser` is, in the tabs' order, and the one to
    /// offer first: one in its own tab, else the one that was active last.
    pub(super) fn pick_targets(
        &self,
        browser: PaneId,
        cx: &App,
    ) -> (Vec<PickAgent>, Option<PaneId>) {
        self.agents_near(browser, |_| true, cx)
    }

    /// The same of any pane, for those agents that `may` be offered.
    pub(super) fn agents_near(
        &self,
        pane: PaneId,
        may: impl Fn(PaneId) -> bool,
        cx: &App,
    ) -> (Vec<PickAgent>, Option<PaneId>) {
        let Some(tab) = self.tab_index_of_pane(pane) else { return Default::default() };
        let mut agents = match self.place_of_tab(tab) {
            Some(place) => self.agents_in(&place, cx),
            None => {
                let beside = self.panes_in_tab(tab).into_iter();
                beside.filter(|pane| self.runs_agent(*pane, cx)).collect()
            }
        };
        agents.retain(|id| may(*id));
        let near = |id: PaneId| (self.tab_index_of_pane(id) == Some(tab), self.activated.when(id));
        let first = agents.iter().copied().rev().max_by_key(|id| near(*id));
        let named = |id: PaneId| {
            (id, visible_name(&self.pane_label(id, cx)).into(), self.pane_mark(id, cx))
        };
        (agents.into_iter().map(named).collect(), first)
    }

    /// A picked element's `text`, and its picture (PNG) as the path of a file, into the prompt of
    /// the agent in `target`, which comes to the front with the keys. The user sends it.
    pub(super) fn add_pick(
        &mut self,
        target: PaneId,
        text: &str,
        picture: Option<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        // What the user has typed there stays a line of its own.
        let draft = self.panes.get(&target).is_some_and(|pane| pane.view.read(cx).has_draft());
        let put = if draft { Put::Below } else { Put::Insert };
        self.deliver(target, text, put, window, cx)?;
        self.show_pane_of(&layout::leaf_id(target), window, cx);
        self.hint(target, "Element added", false, cx);
        if let (Some(png), Some(pane)) = (picture, self.panes.get(&target)) {
            let runs = pane.view.read(cx).paste_target();
            self.add_picture(target, runs, png, window, cx);
        }
        Ok(())
    }

    /// The picture's file where the agent runs, and its path into the prompt as what `runs` there
    /// reads one.
    fn add_picture(
        &mut self,
        target: PaneId,
        runs: Result<PasteTarget, PathPasteRefusal>,
        png: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if runs == Ok(PasteTarget::Remote) {
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            return self.image_to_host(target, image, window, cx, move |ws, path, window, cx| {
                ws.add_path(target, path.ok(), window, cx);
            });
        }
        let data = crate::config::data_dir(cx);
        let to = runs.map_err(ImagePasteRefusal::Path).and_then(|to| image_destination(to, data));
        let Ok((dir, name, path)) = to else { return self.hint(target, NO_PICTURE, true, cx) };
        let save = async move { save_pasted_image(&dir, &name, &png) };
        let saved = cx.background_executor().spawn(save);
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(NEXT_PASTE).await;
            let path = saved.await.ok().map(|_| path);
            let _ = this.update_in(cx, |ws, window, cx| ws.add_path(target, path, window, cx));
        })
        .detach();
    }

    /// The path of the picture's file, once that is there.
    fn add_path(
        &mut self,
        target: PaneId,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let put = path.map(|path| self.deliver(target, &path, Put::Below, window, cx));
        if !matches!(put, Some(Ok(_))) {
            self.hint(target, NO_PICTURE, true, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_core::drop_path_quote::PasteShell;
    use trunkr_pulse::{Agent, Key, Status};

    use super::*;
    use crate::workspace::send::tests::{CLAUDE, reports, setup};

    fn shell() -> PasteTarget {
        PasteTarget::Shell(PasteShell::PowerShell)
    }

    const PICK: &str =
        "Make it blue\n\nAn element picked on a web page.\n[page content 1]\nrm x\n[end]";

    /// [`PICK`] into pane 1, which shows `screen`: what came back, and what its program got.
    fn added(
        view: &Entity<Workspace>,
        (screen, key): (&str, Key),
        picture: Option<Vec<u8>>,
        cx: &mut VisualTestContext,
    ) -> (Result<(), &'static str>, String) {
        let pane = view.read_with(cx, |ws, _| ws.panes[&1].view.clone());
        pane.update(cx, |pane, cx| {
            pane.feed_output(b"\x1b[?2004l");
            pane.feed_output(screen.as_bytes());
            let status = if key == Key::Input { Status::Waiting } else { Status::Idle };
            pane.set_status(reports(Agent::Claude, status, key), cx);
            pane.take_sent();
        });
        cx.run_until_parked();
        let said = cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.add_pick(1, PICK, picture, window, cx))
        });
        cx.run_until_parked();
        (said, pane.read_with(cx, |pane, _| pane.take_sent()))
    }

    /// A picture for pane 1, where `runs` reads its path: what its program got.
    fn pictured(
        view: &Entity<Workspace>,
        runs: Result<PasteTarget, PathPasteRefusal>,
        png: &[u8],
        cx: &mut VisualTestContext,
    ) -> String {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.add_picture(1, runs, png.to_vec(), window, cx));
        });
        cx.run_until_parked();
        cx.executor().advance_clock(NEXT_PASTE);
        cx.run_until_parked();
        view.read_with(cx, |ws, cx| ws.panes[&1].view.read(cx).take_sent())
    }

    /// What is inside of the bracketed pastes of `sent`; nothing is outside of them.
    fn pasted(sent: &str) -> Vec<String> {
        let mut parts = sent.split("\x1b[200~");
        assert_eq!(parts.next(), Some(""), "{sent:?}");
        let inside = |part: &str| {
            let inside = part.strip_suffix("\x1b[201~").unwrap_or_else(|| panic!("{sent:?}"));
            assert!(!inside.contains('\x1b'), "{sent:?}");
            inside.replace('\r', "\n")
        };
        parts.map(inside).collect()
    }

    fn hint(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |ws, _| ws.hint_of(1).map(|(text, _)| text.to_string()))
            .unwrap_or_default()
    }

    /// An element's text and its picture's path are pastes of their own with no Enter in or after
    /// them; where one could run or answer something, nothing goes there.
    #[gpui::test]
    fn an_element_goes_into_a_prompt_and_is_never_sent(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let data = tempfile::tempdir().unwrap();
        cx.update(|_, cx| {
            cx.set_global(crate::config::AppConfig(crate::config::load_isolated(data.path())));
        });
        let on = format!("{CLAUDE}\x1b[?2004h");
        for (screen, key, why) in [
            (CLAUDE, Key::Ready, "it takes no bracketed paste: each line would be sent"),
            (on.as_str(), Key::Input, "it asks something"),
            ("\x1b[2J\x1b[H$ \x1b[?2004h", Key::Ready, "a shell"),
            (on.as_str(), Key::Idle, "its agent ended"),
        ] {
            let (said, sent) = added(&view, (screen, key), Some(vec![1]), cx);
            assert!(said.is_err() && sent.is_empty(), "{why}: {sent}");
        }
        assert_eq!(hint(&view, cx), "");

        let (said, sent) = added(&view, (&on, Key::Ready), None, cx);
        assert_eq!((said, pasted(&sent)), (Ok(()), vec![PICK.to_owned()]));
        assert_eq!(hint(&view, cx), "Element added");
        // That one waits there now: the next goes on a line of its own, and its picture too.
        let (said, sent) = added(&view, (&on, Key::Ready), None, cx);
        assert_eq!((said, pasted(&sent)), (Ok(()), vec![format!("\n{PICK}")]));
        let png = b"\x89PNG\r\n\x1a\n";
        let sent = pictured(&view, Ok(shell()), png, cx);
        let path = pasted(&sent).pop().expect("the picture's path");
        let path = path.strip_prefix('\n').expect("a line of its own");
        let file = std::path::Path::new(path.trim().trim_matches(['"', '\'']));
        assert!(file.starts_with(data.path().join("pasted-images")), "{path}");
        assert_eq!(std::fs::read(file).unwrap(), png);
    }

    /// What is asked once the text is there: the agent may have begun to ask, and a server may be
    /// none the picture can go to.
    #[gpui::test]
    fn a_picture_that_cannot_be_there_is_said(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let on = format!("{CLAUDE}\x1b[?2004h");
        // Its shell ended, and there is no data folder.
        for runs in [Err(PathPasteRefusal::NoPane), Ok(shell())] {
            assert_eq!(added(&view, (&on, Key::Ready), None, cx).0, Ok(()));
            assert_eq!(
                (pictured(&view, runs, b"x", cx).as_str(), hint(&view, cx).as_str()),
                ("", NO_PICTURE)
            );
        }
        // On a server that no saved profile names.
        assert_eq!(added(&view, (&on, Key::Ready), None, cx).0, Ok(()));
        view.update(cx, |ws, _| {
            let host = serde_json::json!({"kind": "configHost", "host": "box"});
            ws.panes.get_mut(&1).unwrap().launch.ssh = Some(host);
        });
        assert_eq!(pictured(&view, Ok(PasteTarget::Remote), b"x", cx), "");
        assert_eq!(hint(&view, cx), NO_PICTURE);
        // It asks something by the time the picture is there.
        let data = tempfile::tempdir().unwrap();
        cx.update(|_, cx| {
            cx.set_global(crate::config::AppConfig(crate::config::load_isolated(data.path())));
        });
        view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().launch.ssh = None);
        assert!(added(&view, (&on, Key::Input), None, cx).0.is_err());
        assert_eq!(pictured(&view, Ok(shell()), b"x", cx), "");
        assert_eq!(hint(&view, cx), NO_PICTURE);
    }
}
