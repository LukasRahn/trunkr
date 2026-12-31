//! Git's colours in the tree: which files are new, changed or in conflict, and what git leaves out.
//! They are read while the tree shows and the window is in front, as the tab Git reads its list
//! ([`Refresher`]), and only in a repository the user trusts. A folder without one looks as it always
//! did.

use std::rc::Rc;

use gpui::{AnyElement, App, Context, FontWeight, SharedString, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::folder_move::Moves;
use trunkr_core::path_links::is_network_path;
use trunkr_git::refresh::{Refresher, Stamp, Why};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, NoRepo, NoRoot, RepoAt};
use trunkr_git::status::RepoStatus;
use trunkr_git::tree::{Mark, Marks};
use trunkr_ui::{Tip, hsla, mono_ms};

use super::{FilesPanel, Root};
use crate::servers;
use crate::workspace::git_on;

/// What the tree knows of its folder's repository.
#[derive(Default)]
pub(super) struct Colours {
    refresher: Refresher,
    marks: Rc<Marks>,
    /// Where the repository is, and what it was on at the last look.
    known: Option<(RepoAt, RepoStatus)>,
    /// Ends the read that runs.
    watch: Watch,
    /// Bumped with each new folder: an older look is dropped.
    epoch: u64,
    /// There is no repository, or none git may look into. Asked again once the tree comes up anew.
    none: bool,
}

/// What one look found.
enum Found {
    Marks(Box<(RepoAt, RepoStatus, Marks, Stamp)>),
    /// Nothing, and nothing changes that by itself.
    None,
    /// git may not look here yet.
    Untrusted,
    /// git did not say.
    Later,
}

/// Looks at `folder`. `known`: the last look's answer, so git is not asked again where the repository
/// is.
fn look(git: &Git, folder: &str, known: Option<(RepoAt, RepoStatus)>, watch: &Watch) -> Found {
    // Windows logs in to a share whose folder it looks at.
    if git.is_here() && is_network_path(folder) {
        return Found::None;
    }
    let (at, last) = match known {
        Some(known) => known,
        None => match git.repo_at(folder) {
            Ok(at) => (at, RepoStatus::default()),
            Err(NoRepo::Untrusted { .. }) => return Found::Untrusted,
            Err(NoRepo::No(NoRoot::Unknown | NoRoot::Failed(_))) => return Found::Later,
            Err(_) => return Found::None,
        },
    };
    let before = Stamp::read(&at, &last);
    let Ok(look) = git.tree_marks(&at, folder, watch) else { return Found::Later };
    let same = look.status.branch == last.branch && look.status.upstream == last.upstream;
    let stamp = if same { before } else { Stamp::read(&at, &look.status) };
    Found::Marks(Box::new((at, look.status, look.marks, stamp)))
}

impl FilesPanel {
    /// Another folder shows, or the same one under another name.
    pub(super) fn drop_colours(&mut self) {
        self.colours.watch.cancel();
        let far = self.root.as_ref().is_some_and(Root::is_there);
        self.colours = Colours {
            epoch: self.colours.epoch + 1,
            refresher: if far { Refresher::on_a_server() } else { Refresher::default() },
            ..Colours::default()
        };
    }

    /// The folders are about to get other names: git's look into them ends, as it would keep them
    /// from it.
    pub(crate) fn let_go(&mut self, moves: &Moves) {
        if matches!(&self.root, Some(Root::Here(root)) if moves.to(&root.to_string_lossy()).is_some())
        {
            let marks = self.colours.marks.clone();
            self.drop_colours();
            self.colours.marks = marks;
        }
    }

    /// Something changed here, or in what the tree lists.
    pub(super) fn colours_moved(&mut self, why: Why, cx: &mut Context<Self>) {
        self.colours.none = false;
        self.colours.refresher.hint(why);
        self.colour(cx);
    }

    /// Whether anybody looks at the tree, and its folder can be asked.
    fn wants_colours(&self, cx: &App) -> bool {
        let reached = || match &self.root {
            Some(Root::Here(_)) => true,
            Some(Root::There(at)) => {
                self.files().is_some() && servers::link(&at.profile, cx) == servers::Link::On
            }
            None => false,
        };
        self.shown && !self.colours.none && reached() && !self.waits_for_its_name(cx)
    }

    /// Asked every [`Root::every`] while the panel shows, and when something happened: reads what git
    /// says where that is due.
    pub(super) fn colour(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            self.colours.none = false;
        }
        let wanted = self.wants_colours(cx);
        self.colours.refresher.show(wanted);
        self.colours.refresher.front(cx.active_window().is_some());
        let Some((at, status)) = self.colours.known.clone().filter(|_| wanted) else {
            return self.read_colours(cx);
        };
        // Whether somebody ran git meanwhile.
        let epoch = self.colours.epoch;
        let look = cx.background_executor().spawn(async move { Stamp::read(&at, &status) });
        cx.spawn(async move |this, cx| {
            let stamp = look.await;
            let _ = this.update(cx, |this, cx| {
                if this.colours.epoch == epoch {
                    this.colours.refresher.stamp(&stamp);
                    this.read_colours(cx);
                }
            });
        })
        .detach();
    }

    fn read_colours(&mut self, cx: &mut Context<Self>) {
        let (folder, disk) = match &self.root {
            Some(Root::Here(folder)) => (folder.to_string_lossy().into_owned(), Disk::Here),
            Some(Root::There(at)) => (at.folder.clone(), Disk::Server(at.profile.as_str().into())),
            None => return,
        };
        if !self.colours.refresher.due(mono_ms()) {
            return;
        }
        self.colours.watch = Watch::default();
        let (git, watch) = (git_on(&disk, cx), self.colours.watch.clone());
        let (known, epoch, began) = (self.colours.known.clone(), self.colours.epoch, mono_ms());
        let read =
            cx.background_executor().spawn(async move { look(&git, &folder, known, &watch) });
        cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.colours.epoch != epoch {
                    return;
                }
                let now = mono_ms();
                let (marks, stamp) = match found {
                    Found::Marks(found) => {
                        let (at, status, marks, stamp) = *found;
                        this.colours.known = Some((at, status));
                        (marks, Some(stamp))
                    }
                    Found::None => {
                        this.colours.none = true;
                        this.colours.known = None;
                        (Marks::default(), None)
                    }
                    Found::Untrusted => (Marks::default(), None),
                    // What git said last stays; where the repository is, is asked anew.
                    Found::Later => {
                        this.colours.known = None;
                        ((*this.colours.marks).clone(), None)
                    }
                };
                this.colours.refresher.done(now.saturating_sub(began), stamp, now);
                if *this.colours.marks != marks {
                    this.colours.marks = Rc::new(marks);
                    cx.notify();
                }
                // Something was asked for meanwhile.
                this.read_colours(cx);
            });
        })
        .detach();
    }

    /// The colour of a row's name, and what stands at its end: a file's letter, as the tab Git has it,
    /// and for a closed folder a dot, as its rows say it themselves once it is open.
    pub(super) fn row_colour(
        &self,
        ix: usize,
        rel: &str,
        dir: bool,
        open: bool,
        t: &ChromeTheme,
    ) -> (Rgba, Option<AnyElement>) {
        let marks = &self.colours.marks;
        let Some(mark) = marks.of_row(rel, dir) else {
            return (if marks.is_ignored(rel) { t.text_faint } else { t.text }, None);
        };
        let (letter, file, folder, colour) = match mark {
            Mark::New => ("N", "New file", "New files in it", t.added),
            Mark::Renamed => ("R", "Renamed", "Changes in it", t.warning),
            Mark::Changed => ("M", "Changed", "Changes in it", t.warning),
            Mark::Conflict => ("!", "Conflict", "A conflict in it", t.danger),
        };
        let end = |word: &'static str, el: gpui::Div| {
            let el = el.debug_selector(move || format!("files-mark-{ix}"));
            let id = SharedString::from(format!("files-mark-{ix}"));
            Tip::new(id, word, el).flex_none().into_any_element()
        };
        let place = || div().flex().flex_none().w(px(12.0)).items_center().justify_center();
        if dir {
            let dot = div().size(px(6.0)).rounded_full().bg(hsla(colour));
            return (t.text, (!open).then(|| end(folder, place().child(dot))));
        }
        let letter = place()
            .text_size(px(tokens::UI_FONT_SM))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(colour))
            .child(letter);
        (colour, Some(end(file, letter)))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use trunkr_git::service::PaneRoot;

    use super::super::tests::{hosted, settle};
    use super::*;

    /// WHEN the tree's folder is a repository, THEN a new file has its mark, one that git leaves out
    /// is told apart, and both go as the files do.
    #[gpui::test]
    fn the_tree_has_gits_colours(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let folder = dirs[0].path();
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let marks = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                panel.update(cx, |panel, cx| panel.colours_moved(Why::OwnWrite, cx));
            });
            settle(cx);
            cx.update(|_, cx| panel.read(cx).colours.marks.clone())
        };
        assert_eq!(*marks(cx), Marks::default(), "there is no repository");
        let git = cx.update(|_, cx| git_on(&Disk::Here, cx));
        git.init(&folder.to_string_lossy()).unwrap();
        let root = git.resolve_root(&folder.to_string_lossy()).ok().unwrap();
        git.trust(&PaneRoot { root, reported: false }, None);
        fs::write(
            folder.join(".gitignore"),
            "*.log
",
        )
        .unwrap();
        fs::write(folder.join("new.txt"), "n").unwrap();
        fs::write(folder.join("run.log"), "l").unwrap();
        fs::create_dir(folder.join("deep")).unwrap();
        fs::write(folder.join("deep/in.txt"), "i").unwrap();
        let now = marks(cx);
        assert_eq!(now.of_row("new.txt", false), Some(Mark::New));
        assert_eq!(now.of_row("deep", true), Some(Mark::New));
        assert!(now.is_ignored("run.log") && !now.is_ignored("new.txt"));
        fs::remove_file(folder.join("new.txt")).unwrap();
        assert_eq!(marks(cx).of_row("new.txt", false), None);
    }
}
