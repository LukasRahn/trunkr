//! A link in the open file is followed: another file of the project opens here, a folder shows in
//! the tree, a heading comes into view, and a web page opens as a link of a note does.

use gpui::{Context, Window};
use trunkr_core::file_links::{Lead, lead};
use trunkr_core::sftp::visible_name;

use super::{FilesPanel, Spot, parent_dir};
use crate::chat_pane::rich::To;

/// What stands where a link leads.
enum There {
    File,
    Folder,
    Nothing,
}

impl FilesPanel {
    /// The link `to` of the open file, with `words` on it.
    pub(super) fn follow(
        &mut self,
        to: &To,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (To::Url(target) | To::File(target, _)) = to;
        let Some(from) = self.doc.read(cx).path().map(|path| parent_dir(path).to_owned()) else {
            return;
        };
        let (path, spot) = match lead(&from, target) {
            Lead::Web => return crate::pane::open_markdown_link(words, target, window, cx),
            Lead::Here(name) => {
                return self.doc.update(cx, |doc, cx| doc.go_to_heading(&name, cx));
            }
            Lead::Nowhere => return self.say_in_file("The link leads out of this folder", cx),
            Lead::File { path, line, heading } => {
                let line = line.map(|line| Spot::At(line, None));
                (path, line.or(heading.map(Spot::Heading)))
            }
        };
        let Some(files) = self.files() else { return self.say_off(cx) };
        let (at, root) = (path.clone(), self.root.clone());
        let look = cx.background_executor().spawn(async move {
            match () {
                () if at.is_empty() || files.list(&at).is_some() => There::Folder,
                () if files.stamp(&at).is_none() && !files.closed() => There::Nothing,
                () => There::File,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let there = look.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.root != root {
                    return;
                }
                match there {
                    There::Nothing => {
                        let name = visible_name(path.rsplit('/').next().unwrap_or(&path));
                        this.say_in_file(format!("{name} is not there"), cx);
                    }
                    There::Folder => {
                        this.reveal(&path, cx);
                        if !path.is_empty() {
                            this.expand(&path, cx);
                            this.keys.mark(path);
                        }
                        cx.notify();
                    }
                    There::File => {
                        this.reveal(&path, cx);
                        this.open_file_at(path, spot, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Under the head of the open file, where the press was.
    fn say_in_file(&mut self, why: impl Into<gpui::SharedString>, cx: &mut Context<Self>) {
        let why = why.into();
        self.doc.update(cx, |doc, cx| {
            doc.problem.set(why.to_string());
            cx.notify();
        });
    }
}
